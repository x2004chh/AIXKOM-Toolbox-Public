import React from 'react';
import {ArrowRight, Check, Globe, PlugZap} from 'lucide-react';
import './qianchuanWorkflow.css';

export const connectionNames={web:'千川网页登录',api:'开放平台 API',hybrid:'混合模式'};
export const workflowSteps=[['connect','登录与接入'],['lookup','查漏'],['products','筛选与排除'],['settings','计划设置'],['review','批量建计划']];
export function savedChannel(){
  try{const value=window.localStorage.getItem('qc-workflow-channel');return ['web','api','hybrid'].includes(value)?value:'web';}catch{return 'web';}
}
export function rememberChannel(channel){
  try{window.localStorage.setItem('qc-workflow-channel',channel);}catch{}
}

export function QianchuanConnection({channel,onChange,busy,webReady,webAccount,apiAccount,owner,onApi,onWeb,ready,shopReady,shopControl,catalogCount=0,compact,onExpand,onNext}){
  const hybridReady=webReady && !!apiAccount && apiAccount===webAccount;
  const connected=channel==='web'?webReady:channel==='api'?!!apiAccount:hybridReady;
  const route=channel==='hybrid'?'API + 网页查漏 · 网页设置与发布':connectionNames[channel]+'查漏与发布';
  if(compact)return <section className="qc-connection-compact" aria-label="当前接入方式">
    <div><strong>{connectionNames[channel]}</strong><small>{route} · {owner?'投放户 '+owner:'尚未连接投放户'}</small></div>
    <label>切换方式<select aria-label="切换接入方式" value={channel} disabled={busy || !ready} onChange={e=>onChange(e.target.value)}>
      {Object.entries(connectionNames).map(([id,name])=><option key={id} value={id}>{name}</option>)}</select></label>
    <button type="button" disabled={busy} onClick={onExpand}>登录与连接管理</button>
    {!connected && <p role="status">所选方式尚未就绪，请进入登录与连接管理完成连接。</p>}
  </section>;
  return <section className="qc-connection-choice" aria-label="选择接入方式">
    <div className="qc-row"><h2>1 · 登录与接入</h2><small>登录和授权会保存在这台电脑，下次有效时直接沿用。</small></div>
    <div className="qc-login-shop"><div><strong>抖店 · 商品清单</strong><small>{shopReady?'已登录，可更新在售商品':'用于读取店内在售商品'}{catalogCount?' · 已存 '+catalogCount+' 款商品，可先沿用清单':''}</small></div>{shopControl}</div>
    <div className="qc-row"><strong>千川 · 当前使用：{connectionNames[channel]}</strong><small>{owner?'投放户 '+owner:'连接后选择投放户'}</small></div>
    <div className="qc-connection-options" role="radiogroup" aria-label="查漏和建计划的接入方式">
      {[['web',Globe,webReady,webAccount,'通过已登录千川操作，可设置网页上的投放选项。'],
        ['api',PlugZap,!!apiAccount,apiAccount,'通过已授权接口查漏与发布；支持的设置以本页为准。'],
        ['hybrid',PlugZap,hybridReady,hybridReady?webAccount:'','API 与网页联合查漏；网页设置与发布，每条计划只提交一次。']].map(([id,Icon,available,account,description])=>
        <button type="button" role="radio" aria-checked={channel===id} aria-label={connectionNames[id]} key={id}
          disabled={busy || !ready} onClick={()=>onChange(id)}>
          <Icon size={20}/><span><strong>{connectionNames[id]}</strong><small>{available?'已连接':'未连接'}{account?' · '+account:''}</small>
            <small>{description}</small></span>{channel===id && <Check size={17}/>}</button>)}
    </div>
    <div className="qc-row qc-connection-help"><span>{busy?'任务正在处理，结束或停止后可切换方式。':
      '同一投放户切换方式会保留查漏结果和商品选择。混合模式只联合读取，统一由网页发布，不会两边重复创建。'}</span>
      {channel!=='web' && <button type="button" disabled={busy || !ready} onClick={onApi}>{apiAccount?'管理 API 授权 / 切户':'连接 API'}</button>}{channel!=='api' && onWeb}</div>
    {!connected && <p className="qc-channel-required" role="status">当前选择的{connectionNames[channel]}尚未就绪，请先完成{channel==='api'?'授权并连接投放户':channel==='hybrid'?'同一投放户的 API 授权和千川网页登录':'登录'}。</p>}
    {!!webAccount && !!apiAccount && webAccount!==apiAccount && <p className="qc-help">两种方式连接的是不同投放户。切换后使用对应投放户的清单与批次。</p>}
    <div className="qc-api-next"><small>{route}。抖店清单可在下一步更新、导入或继续使用本机记录。</small><button className="qc-primary" disabled={busy || !ready || !connected} onClick={onNext}>下一步：查漏<ArrowRight size={15}/></button></div>
  </section>;
}

export default function QianchuanWorkflow({step,onStep,busy,canProducts,canSettings,canReview,roi,onRoi,onTasks}){
  const current=workflowSteps.findIndex(([id])=>id===step);
  return <div className="qc-workflow-bar">
    <nav className="qc-workflow" aria-label="批量建计划步骤">
      {workflowSteps.map(([id,label],index)=><React.Fragment key={id}>
        {index>0 && <ArrowRight size={15} aria-hidden="true"/>}
        <button type="button" aria-current={!roi && id===step?'step':undefined}
          disabled={busy || (id==='products' && !canProducts) || (id==='settings' && !canSettings) || (id==='review' && !canReview)}
          onClick={()=>onStep(id)}><span className="qc-workflow-number">{index+1}</span><span>{label}</span></button>
      </React.Fragment>)}
    </nav>
    {onTasks && <button className="qc-link" disabled={busy} onClick={onTasks}>任务与存档</button>}
    <button className="qc-link" disabled={busy} onClick={onRoi}>{roi?'返回建计划':'计划与 ROI'}</button>
    {!roi && <p className="qc-workflow-hint">第 {Math.max(0,current)+1} 步 / 5 · {[
      '登录抖店与千川，选择 API、网页登录或混合方式。',
      '选择商品和抖音号，查找需要处理的商品。','勾选需要新建的商品；已有计划缺号时在原计划补号。',
      '核实所选号，设置预算、ROI 和投放选项。','核对本次商品、设置和接入方式，再确认执行。'
    ][Math.max(0,current)]}</p>}
  </div>;
}
