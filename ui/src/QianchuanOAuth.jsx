import Feedback from './Feedback.jsx';
import {useFeedback} from './useFeedback.js';
import React, {useEffect, useRef, useState} from 'react';
import {Copy, ExternalLink, RefreshCw} from 'lucide-react';
import {webConnectionLabel} from './qianchuanSessionStatus';

const callbackUrl='http://127.0.0.1:17645/oauth/qianchuan/callback';

function CallbackAddress() {
  const input=useRef(null);
  const [copied,setCopied,dismissCopy]=useFeedback('', undefined, '千川乘方');
  async function copy() {
    try {
      if (!navigator.clipboard?.writeText) throw Error();
      await navigator.clipboard.writeText(callbackUrl);
      setCopied('已复制回调地址');
    } catch {
      input.current?.focus();
      input.current?.select();
      let done=false;
      try {done=document.execCommand('copy');} catch { /* Existing selection remains available to copy. */ }
      setCopied(done?'已复制回调地址':'地址已选中，按 Ctrl+C 复制');
    }
  }
  return <div className="qc-oauth-callback">
    <label>本机回调地址<input ref={input} value={callbackUrl} readOnly spellCheck={false}/></label>
    <button type="button" onClick={copy}><Copy size={14}/>复制回调地址</button>
    {copied && <small role="status"><Feedback dismiss={dismissCopy}>{copied}</Feedback></small>}
  </div>;
}

const stateNames={
  idle:'连接巨量引擎工作台', waiting:'等待官方授权', exchanging:'已收到回调，正在读取授权账户',
  choose_account:'授权已收到，选择一个投放户即可查漏', connected:'工作台已连接', cancelled:'已取消本次授权',
  restoring:'正在恢复上次的千川连接', restore_retry:'上次的千川连接暂未恢复',
  expired:'需要重新授权', error:'本次授权未完成'
};

function linkProblem(text) {
  if(!text)return '';
  if(text===callbackUrl)return '这是本机回调地址，请把它登记在开放平台的应用回调设置里。这里的授权链接可以留空。';
  const invalid='请输入开放平台应用详情里的完整 HTTPS 授权链接，或清空后使用默认入口。';
  try {
    const hasScheme=/^[a-z][a-z0-9+.-]*:/i.test(text);
    const url=new URL(hasScheme?text:'https://'+text);
    const workbench=['qianchuan.jinritemai.com','qianchuan.oceanengine.com','www.shoppingads.cn'].includes(url.hostname);
    if(workbench && (url.pathname==='/' || /^\/(overall-prom|create-ad)(\/|$)/.test(url.pathname)))
      return '这是千川投放后台的网址。清空后，工具箱会根据 App ID 打开官方授权页。';
    return !hasScheme || url.protocol!=='https:'?invalid:'';
  } catch {return invalid;}
}

export default function QianchuanOAuth({active,visible,ready,busy,call,account,onConnected,onAccountStatus,onGuard,onPending,onAccountName,onOpenSettings,web,webAccount}) {
  const [changeApp,setChangeApp]=useState(false),[flow,setFlow]=useState(null);
  const [forgetting,setForgetting]=useState(false);
  const [operation,setOperation]=useState(''),[error,setError]=useState(''),[statusError,setStatusError]=useState('');
  const [linkError,setLinkError]=useState(''),[accountError,setAccountError]=useState('');
  const advanced=useRef(null);
  const [advertiser,setAdvertiser]=useState('');
  const [manual,setManual]=useState(false),[verifying,setVerifying]=useState(false);
  const [workspace,setWorkspace]=useState(''),[search,setSearch]=useState('');
  const [connectError,setConnectError]=useState(''),[checks,setChecks]=useState(0);
  const form=useRef(null),locked=useRef(false),generation=useRef(0),alive=useRef(true),startedHere=useRef(false);
  const current=useRef({account,onConnected,onAccountStatus});
  current.current={account,onConnected,onAccountStatus};
  const phase=flow?.phase || 'idle',waiting=phase==='waiting' || phase==='exchanging';
  const pending=waiting || phase==='restoring' || phase==='choose_account' || flow?.refreshing===true;
  const choices=Array.isArray(flow?.advertisers)?flow.advertisers:[];
  const workspaces=Array.isArray(flow?.workspaces)?flow.workspaces:[];
  const group=workspaces.some(w=>w.id===workspace)?workspace:'';
  const query=search.trim().toLowerCase();
  const matching=choices.filter(a=>(!group || a.workspace_ids?.includes(group)) &&
    (!query || (String(a.id)+' '+(a.name || '')).toLowerCase().includes(query)));
  const switching=phase==='connected' && (flow.can_switch===true || flow.refreshing===true);
  const incomplete=flow?.accounts_complete===false || (!choices.length && flow?.accounts_complete!==true);
  const canSelect=/^\d+$/.test(advertiser.trim()) && ((incomplete && (!choices.length || manual)) || matching.some(a=>String(a.id)===advertiser))
    && (!switching || advertiser!==account);
  const actionBlocked=busy || !ready || !!operation || !!flow?.refreshing;
  useEffect(()=>{const item=choices.find(a=>String(a.id)===account);onAccountName(item?.name || '');},[account,flow,onAccountName]);
  const switchingAccount=operation==='select' || operation==='forget' || (!!account && verifying && phase==='connected' &&
    !!flow?.advertiser_id && String(flow.advertiser_id)!==account);
  useEffect(()=>{onGuard(switchingAccount);},[switchingAccount,onGuard]);
  useEffect(()=>{onPending(pending?phase:'');},[pending,phase,onPending]);
  useEffect(()=>{alive.current=true;return ()=>{alive.current=false;};},[]);
  useEffect(()=>{if(!active || !visible){form.current?.reset();setChangeApp(false);setLinkError('');setAccountError('');}},[active,visible]);
  async function readStatus() {
    const seq=++generation.current;
    const reply=await call('qianchuan_local_oauth','status',{});
    if (!alive.current || locked.current || seq!==generation.current)return;
    if (!reply?.ok || !reply.data?.phase)throw Error(reply?.error || '未读到本机授权状态。');
    setFlow(reply.data);setStatusError('');
  }
  useEffect(()=>{
    if(!active || !ready)return;
    let stopped=false;
    const poll=()=>{if (!locked.current)readStatus().catch(err=>{if(!stopped && alive.current)setStatusError(err.message);});};
    poll();
    const timer=pending?setInterval(poll,1400):phase==='restore_retry' || account?setInterval(poll,10000):null;
    window.addEventListener('focus',poll);
    return ()=>{stopped=true;generation.current++;clearInterval(timer);window.removeEventListener('focus',poll);};
  },[active,visible,ready,call,pending,account,phase]);
  useEffect(()=>{
    if(!active || !ready || !flow || !['connected','choose_account','expired','error','cancelled','idle'].includes(phase))return;
    let fresh=true;
    const expected=String(flow.advertiser_id || '');
    setVerifying(true);
    call('qianchuan','status',{}).then(reply=>{
      if(!fresh)return;
      if(!reply?.ok || !reply.data)throw Error('未能读取广告账户连接状态。');
      if(phase!=='connected' || !reply.data.connected || !expected || String(reply.data.advertiser_id)!==expected){
        current.current.onAccountStatus(reply.data);
        if(phase==='connected' && startedHere.current)throw Error('已收到授权回执，尚未核实广告账户连接。');
        return;
      }
      setConnectError('');
      if(startedHere.current && !flow?.last_error)current.current.onConnected(reply.data);
      else if(current.current.account!==expected)current.current.onAccountStatus(reply.data);
      startedHere.current=false;
    }).catch(err=>{if(fresh)setConnectError(err.message || '未能读取广告账户连接状态。');})
      .finally(()=>{if(fresh)setVerifying(false);});
    return ()=>{fresh=false;setVerifying(false);};
  },[active,ready,phase,flow?.advertiser_id,flow?.last_error?.category,flow?.last_error?.request_id,checks,call]);
  async function act(action,payload) {
    const stopping=flow?.refreshing && (action==='stop_refresh' || action==='cancel');
    if(!ready || busy || locked.current || (actionBlocked && !stopping))return;
    locked.current=true;generation.current++;setOperation(action);if(action==='select' || action==='forget')onGuard(true);setError('');setStatusError('');
    try {
      const reply=await call('qianchuan_local_oauth',action,payload);
      if(!reply?.ok || !reply.data?.phase)throw Error(reply?.error || '本机授权服务未返回结果。');
      if(!alive.current)return;
      setFlow(reply.data);
      setForgetting(false);
      if(action==='refresh' || action==='cancel' || action==='stop_refresh')setChecks(v=>v+1);
      if(action==='start' && ['waiting','exchanging','choose_account','connected'].includes(reply.data.phase)){
        form.current?.reset();startedHere.current=true;setChangeApp(false);setAdvertiser('');setManual(false);setWorkspace('');setSearch('');setConnectError('');setLinkError('');setAccountError('');
      }
      if(action==='select' && reply.data.phase==='connected' && String(reply.data.advertiser_id)===payload.advertiser_id){
        startedHere.current=true;setAdvertiser('');setManual(false);setChecks(v=>v+1);
      }
      if(action==='cancel' || action==='forget')startedHere.current=false;
    } catch(err) {
      if(!alive.current)return;
      const message=err.message || '本机授权服务暂不可用。';
      if(action==='start' && payload.authorization_url && /链接|网址|redirect_uri|授权入口/i.test(message)){
        if(advanced.current)advanced.current.open=true;
        setLinkError(message);
      } else setError(message);
    }
    finally {locked.current=false;if(alive.current)setOperation('');}
  }
  function start(event) {
    event.preventDefault();
    const fields=event.currentTarget.elements;
    const authorization_url=fields.authorization_url.value.trim(),advertiser_id=fields.advertiser_id.value.trim();
    const reason=linkProblem(authorization_url);
    if(reason){
      advanced.current.open=true;setLinkError(reason);fields.authorization_url.focus();return;
    }
    if(advertiser_id && !/^\d+$/.test(advertiser_id)){
      advanced.current.open=true;setAccountError('广告账户 ID 请填写完整数字，或留空后从授权结果中选择。');
      fields.advertiser_id.focus();return;
    }
    const app_id=fields.app_id.value.trim(),app_secret=fields.app_secret.value.trim();
    if(!app_id || !app_secret)return;
    act('start',{app_id,app_secret,...(authorization_url?{authorization_url}:{}),...(advertiser_id?{advertiser_id}:{})});
  }
  function useDefaultLink() {
    const url=form.current?.elements.authorization_url;
    if(url){url.value='';url.focus();}
    setLinkError('');setError('');
  }
  const picker=<div className="qc-account-picker">
    {switching && <strong>切换本次授权的投放账户</strong>}
    {flow?.accounts_message && <p>{flow.accounts_message}</p>}
    {switching && <p>切换后会载入该投放户上次的商品清单和抖音号。未提交的计划预览会关闭。</p>}
    {!!workspaces.length && <div className="qc-controls">{workspaces.length===1?<p>工作台 · {workspaces[0].name || workspaces[0].id}</p>:
      <label>按工作台筛选<select value={group} disabled={actionBlocked} onChange={e=>{setWorkspace(e.target.value);setManual(false);setAdvertiser('');}}>
        <option value="">全部工作台</option>{workspaces.map(w=><option key={w.id} value={w.id}>{w.name || w.id}</option>)}</select></label>}</div>}
    {choices.length>8 && <div className="qc-controls"><label>搜索账户名称或 ID<input value={search} onChange={e=>{setSearch(e.target.value);setManual(false);setAdvertiser('');}}/></label></div>}
    <form className="qc-controls" onSubmit={e=>{e.preventDefault();if(canSelect)act('select',{advertiser_id:advertiser.trim(),
      ...(switching?{expected_advertiser_id:account}:{})});}}>
      {!!choices.length && <label>已授权广告账户<select value={manual?'manual':advertiser} disabled={actionBlocked} onChange={e=>{
        setManual(e.target.value==='manual');setAdvertiser(e.target.value==='manual'?'':e.target.value);
      }}><option value="">{matching.length?'请选择投放账户':'此筛选下暂无投放账户'}</option>{matching.map(a=><option key={a.id} value={String(a.id)}>
        {a.name?a.name+' · ':''}{a.id}{a.id===account?' （当前）':''}</option>)}
        {incomplete && <option value="manual">手动输入其它投放账户 ID</option>}</select></label>}
      {incomplete && (!choices.length || manual) && <label>要连接的广告账户 ID<input required inputMode="numeric" pattern="[0-9]+" autoComplete="off" value={advertiser} onChange={e=>setAdvertiser(e.target.value)}/></label>}
      <button className="qc-primary" disabled={actionBlocked || !canSelect}>{switching?'确认切换投放账户':'使用这个投放户'}</button>
      {flow?.can_refresh && <button type="button" disabled={actionBlocked} onClick={()=>act('refresh',{})}><RefreshCw size={14}/>{operation==='refresh'?'正在刷新…':'刷新账户列表'}</button>}
      {phase==='choose_account' && <button type="button" disabled={actionBlocked} onClick={()=>act('cancel',{})}>放弃本次授权</button>}
    </form>
    {busy && <p>当前任务结束后可以切换投放账户。</p>}
  </div>;
  const issue=flow?.last_error;
  const apiIssue=!!issue || ['error','expired','restore_retry'].includes(phase) || !!connectError;
  const detail=issue?.message || flow?.message || connectError || statusError;
  const platformCode=issue?.platform_code ?? /(?:平台)?错误码\s*[:：]?\s*(\d+)/.exec(detail || '')?.[1];
  const linked=!!account && (phase!=='connected' || String(flow?.advertiser_id || '')===account);
  const webText=webConnectionLabel(web,webAccount,account);
  const apiTitle='开放平台 API '+(linked?'已连接':!flow || phase==='connected'?'正在核对投放户':
    phase==='restore_retry'?'等待恢复':phase==='restoring'?'正在恢复':phase==='expired'?'授权待更新':
    phase==='waiting'?'等待官方授权':phase==='choose_account'?'等待选择投放户':phase==='exchanging'?'正在换取令牌':'尚未连接');
  const stageName={exchange:'换取 API 访问令牌',refresh:'刷新 API 访问令牌',callback:'接收官方授权回调'}[issue?.stage];
  if(!visible && !flow?.save_warning && (!pending || web?.ready))return <section className={apiIssue?'qc-connection-summary':'qc-connection-summary qc-connection-inline'} aria-label="当前连接状态">
    <div><strong>千川网页登录</strong><span>{webText}</span></div>
    <div><strong>{apiTitle}</strong>
      {apiIssue && <details><summary>上次 API 授权记录{platformCode?' · '+platformCode:''}</summary>
        {stageName && <p>处理阶段 · {stageName}</p>}{detail && <p>{detail}</p>}{issue?.action && <p>{issue.action}</p>}
        <button type="button" disabled={!ready || busy} onClick={onOpenSettings}>处理 API 授权</button></details>}
      {pending && <button type="button" className="qc-link" disabled={!ready || busy} onClick={onOpenSettings}>查看 API 授权进度</button>}</div>
  </section>;
  if(!visible && !pending && !flow?.save_warning && !connectError)return null;
  if(!flow)return <section className="qc-oauth" role="status">{statusError || '正在查看本机授权状态…'}</section>;
  return <section className="qc-oauth" aria-label="在这台电脑上授权">
    <div className="qc-oauth-status" role="status"><strong>{phase==='error'?'本次开放平台 API 授权未完成':stateNames[phase] || '请核对本机授权状态'}</strong>
      {phase==='connected' && flow?.advertiser_id && <small> · 广告账户 {flow.advertiser_id}</small>}
      {phase!=='idle' && flow?.message && <p>{flow.message}</p>}
      {issue && <div><small>上次 API 授权记录{platformCode?' · '+platformCode:''}</small>
        {issue.message && issue.message!==flow.message && <p>{issue.message}</p>}{issue.action && <p>{issue.action}</p>}
        {issue.request_id && <small>请求编号 {issue.request_id}</small>}</div>}
      {phase==='waiting' && <p>在浏览器确认后回到这里，工具箱会自动读取投放户。</p>}</div>
    {(error || statusError) && <p className="qc-alert error" role="alert">{error || statusError}</p>}
    {flow.save_warning && <p className="qc-alert" role="status">{flow.save_warning}</p>}
    {flow?.refreshing && phase!=='restoring' && <div className="qc-row"><span role="status">正在读取工作台下的投放账户…</span>
      <button type="button" disabled={!ready || busy || !!operation} onClick={()=>act('stop_refresh',{})}>停止读取账户名单</button></div>}
    {connectError && <div className="qc-alert error" role="alert">{connectError} <button disabled={actionBlocked} onClick={()=>setChecks(v=>v+1)}>重新核对授权账户</button></div>}
    {phase==='restoring'?null:phase==='restore_retry' && !changeApp?<div className="qc-row">
      <button className="qc-primary" disabled={actionBlocked} onClick={()=>act('resume',{})}><RefreshCw size={14}/>立即重试</button>
      <button disabled={actionBlocked} onClick={()=>setChangeApp(true)}>更换授权</button></div>:
    waiting?<div className="qc-row">
      <button disabled={actionBlocked} onClick={()=>readStatus().catch(err=>setStatusError(err.message))}><RefreshCw size={14}/>刷新授权状态</button>
      <button disabled={!ready || busy || !!operation} onClick={()=>act('cancel',{})}>取消本次授权</button></div>:
    phase==='choose_account'?picker:
    phase==='connected' && !changeApp?<>{switching && picker}<button type="button" disabled={actionBlocked} onClick={()=>setChangeApp(true)}>{switching?'更换授权应用或重新授权':'重新授权其他应用或账户'}</button></>:
      active && (visible || changeApp) && <form ref={form} onSubmit={start} autoComplete="off">
        <p>到官方页面选择工作台并确认，完成前请保持工具箱运行。{flow.persistent && '授权将由当前 Windows 用户加密保存，下次自动连接上次的投放户。'}</p>
        <div className="qc-controls"><label>App ID<input required name="app_id" defaultValue={flow.app_id_hint || ''} inputMode="numeric" pattern="[0-9]+" spellCheck="false" autoComplete="off" readOnly={!!operation}/></label>
          <label>App Secret<input required name="app_secret" type="password" pattern={'.*\\S.*'} spellCheck="false" autoComplete="new-password" readOnly={!!operation}/></label></div>
        <details ref={advanced}><summary>应用设置与回调地址</summary>
          <CallbackAddress/>
          <p>如果需要沿用平台链接指定的授权范围，可从开放平台应用详情复制授权链接。留空即可使用默认入口。</p>
          <div className="qc-controls"><label>官方授权链接（可选）<input name="authorization_url" inputMode="url" spellCheck="false" autoComplete="off"
            aria-invalid={!!linkError} aria-describedby={linkError?'qc-oauth-link-error':undefined}
            onChange={()=>setLinkError('')} onBlur={e=>{const reason=linkProblem(e.target.value.trim());if(reason)setLinkError(reason);}}/></label>
            <label>指定广告账户 ID（可选）<input name="advertiser_id" inputMode="numeric" autoComplete="off" placeholder="留空后按授权结果选择"
              aria-invalid={!!accountError} onChange={()=>setAccountError('')}/></label></div>
          {linkError && <div id="qc-oauth-link-error" className="qc-alert error qc-oauth-fix" role="alert">
            <span>{linkError}</span><button type="button" disabled={actionBlocked} onClick={useDefaultLink}>清空链接，使用默认入口</button></div>}
          {accountError && <p className="qc-alert error" role="alert">{accountError}</p>}
        </details>
        <div className="qc-row"><button className="qc-primary" disabled={actionBlocked}><ExternalLink size={14}/>{operation==='start'?'正在打开授权页…':'打开官方授权页'}</button>
          {phase==='connected' && changeApp && <button type="button" disabled={actionBlocked} onClick={()=>{form.current?.reset();setChangeApp(false);setLinkError('');setAccountError('');}}>取消填写</button>}</div>
      </form>}
    {flow.saved && visible && !waiting && phase!=='restoring' && <div className="qc-row">
      {['cancelled','idle','expired','error'].includes(phase) && <button disabled={actionBlocked} onClick={()=>act('resume',{})}>恢复已保存的授权</button>}
      {forgetting?<><small>移除后，下次使用 API 需要重新授权。</small>
        <button disabled={actionBlocked} onClick={()=>act('forget',{})}>确认移除</button>
        <button onClick={()=>setForgetting(false)}>保留授权</button></>:
        <button disabled={actionBlocked} onClick={()=>setForgetting(true)}>移除本机授权</button>}
    </div>}
  </section>;
}
