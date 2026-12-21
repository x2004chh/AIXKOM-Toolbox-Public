import {bridgeError,Diagnostic} from './QianchuanDiagnostic';
import React,{useEffect,useState} from 'react';

const statusNames={pending:'待核对',published:'已发布',paused:'暂停已确认',pause_pending:'待暂停',pause_requested:'已请求暂停，待回读',review:'需复核',failed:'失败',skipped:'已跳过',awaiting_publish:'待核对发布',waiting:'等待计划回执',created:'已建计划',needs_confirmation:'需核实已发布计划的素材'};
export default function QianchuanWebReceipts({active,ready,localReady=ready,busy,run,call,revision,owner,compact}) {
  const [record,setRecord]=useState(null);
  const rows=owner && record?.owner===owner?record.rows:[];
  const [error,setError]=useState('');
  function accept(reply){
    if(!reply?.ok || !Array.isArray(reply.data?.rows))throw bridgeError(reply,'未能读取当前投放户的计划回执。');
    setRecord({owner,rows:reply.data.rows.filter(row=>row.account_id===owner)});setError('');
  }
  useEffect(()=>{
    if(!active || !localReady || !owner)return;
    let current=true;
    setError('');
    call('qianchuan_workbench_receipt','status',{advertiser_id:owner}).then(reply=>{if(current)accept(reply);}).catch(err=>{if(current)setError(err.message);});
    return ()=>{current=false;};
  },[active,localReady,call,revision,owner]);
  if(!rows.length)return owner && error?<section className="qc-card"><p className="qc-alert error" role="alert">{error}</p><button disabled={!localReady || busy} onClick={()=>run('重新读取发布回执…',async()=>accept(await call('qianchuan_workbench_receipt','status',{advertiser_id:owner})))}>重新读取发布回执</button></section>:null;
  const reconcile=()=>run('只读核对发布与暂停状态…',async ()=>{
    setError('');
    accept(await call('qianchuan_workbench_receipt','reconcile',{advertiser_id:owner}));
  });
  const confirm=row=>run('暂停已确认的零视频计划…',async ()=>{
    setError('');
    accept(await call('qianchuan_workbench_receipt','confirm_pause',{advertiser_id:owner,account_id:row.account_id,plan_id:row.plan_id,plan_name:row.plan_name}));
  });
  const receipts=<section className="qc-card" aria-label="登录态建计划回执"><div className="qc-row"><h2>登录态建计划回执</h2>
    <button disabled={!ready || busy} onClick={reconcile}>只读核对发布与暂停状态</button></div>
    <p className="qc-help qc-summary">投放户 {owner}。{!ready && '连接该户的千川网页后可核对官方回执。'}需要暂停时，请先查看目标计划的素材，再点击该行的确认暂停按钮。</p>
    {error && <p className="qc-alert error" role="alert">{error}</p>}
    <div className="qc-scroll"><table><thead><tr><th>商品 ID</th><th>新计划</th><th>处理状态</th><th>说明</th></tr></thead><tbody>
      {rows.map((r,i)=><tr key={i}><td>{r.product_id}</td><td>{r.plan_name || '待识别'}<small>{r.plan_id}</small></td>
        <td>{statusNames[r.status]||r.status}</td><td>{r.message}<Diagnostic info={r.diagnostic}/>{r.status==='needs_confirmation' && <div className="qc-confirm-pause">
          <small>账户 {r.account_id} · 计划 {r.plan_id} · 所选抖音号 {(r.author_ids||[]).join('、') || '未提供'}</small>
          <button disabled={busy || !ready || !r.account_id || !r.plan_id || !r.plan_name} onClick={()=>confirm(r)}>已核对本计划仍无视频，确认暂停</button>
        </div>}</td></tr>)}
    </tbody></table></div></section>;
  return compact?<details className="qc-disclosure"><summary>发布与暂停回执 <small>{rows.length} 款</small></summary>{receipts}</details>:receipts;
}
