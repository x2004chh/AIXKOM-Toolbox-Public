import {bridgeError,Diagnostic} from './QianchuanDiagnostic';
import React,{useState} from 'react';

const roiStatus={updated:'已修改',changed:'已修改',skipped:'已跳过',skip:'已跳过',review:'待核对',failed:'失败',pending:'回执待核对',unknown:'回执待核实',submitting:'已提交，待回执',unchanged:'未修改'};
const fmt=value => {
  if (!value) return '—';
  const milliseconds = typeof value==='number' ? (value<1e12?value*1000:value) : Date.parse(value);
  return Number.isFinite(milliseconds)?new Intl.DateTimeFormat('zh-CN',{timeZone:'Asia/Shanghai',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false}).format(milliseconds):String(value);
};

export default function QianchuanWebRoi({owner,ready,busy,run,call,login}) {
  const [id,setId]=useState(''), [roi,setRoi]=useState('');
  const [preview,setPreview]=useState(null),[receipts,setReceipts]=useState(null);
  function edit(setter,value){setter(value);setPreview(null);setReceipts(null);}
  function getPreview(){
    run('核对官方计划的当前 ROI 和修改日志…',async ()=>{
      setPreview(null);setReceipts(null);
      const result=await call('qianchuan_workbench_roi','preview',{plan_id:id.trim(),roi:Number(roi),...(owner?{expected_account_id:owner}:{})});
      if(!result?.ok)throw bridgeError(result,'登录态 ROI 核对失败。');
      if(!Array.isArray(result.data?.rows))throw Error('千川未返回有效预览。');
      setPreview(result.data);
    },{kind:'qianchuan',label:'重新核对计划日志',retry:getPreview});
  }
  function apply(){
    if(!preview?.preview_id)return;
    const ticket=preview.preview_id;
    run('提交此计划的 ROI 调整…',async ()=>{
      setPreview(null);
      const result=await call('qianchuan_workbench_roi','apply',{preview_id:ticket,...(owner?{expected_account_id:owner}:{})});
      if(!result?.ok)throw bridgeError(result,'未能确认 ROI 修改结果，请重新核对。');
      if(!Array.isArray(result.data?.rows))throw Error('未收到修改回执，请重新核对。');
      setReceipts(result.data.rows);
    });
  }
  return <section className="qc-card" aria-label="登录千川调整 ROI"><h2>登录千川调整 ROI</h2>
    {login}
    <p className="qc-help qc-summary">填入完整计划 ID 和目标 ROI。工具会在专用千川会话中打开计划，核对当前 ROI 及最近一小时的修改日志。预览通过后可确认修改。</p>
    <fieldset className="qc-fieldset" disabled={busy || !ready}><div className="qc-controls">
      <label>千川计划 ID<input inputMode="numeric" autoComplete="off" value={id} onChange={e=>edit(setId,e.target.value)}/></label>
      <label>计划目标 ROI<input type="number" min="0" step="any" value={roi} onChange={e=>edit(setRoi,e.target.value)}/></label>
      <button className="qc-primary" disabled={!/^[1-9][0-9]*$/.test(id.trim()) || !(Number(roi)>0)} onClick={getPreview}>核对日志与预览调整</button></div>
      {preview && <><div className="qc-scroll"><table><thead><tr><th>计划 ID</th><th>原 ROI → 目标 ROI</th><th>最近修改 / 解锁（北京时间）</th><th>核对结果</th></tr></thead><tbody>
      {preview.rows.map((row,i)=><tr key={i}><td>{row.id}</td><td>{row.old??'未确认'} → {row.target??roi}</td>
        <td>{fmt(row.last_changed)} / {fmt(row.unlock_at)}</td><td>{row.action==='change'?'可修改':row.action==='skip'?'跳过':'待核对'}<small>{row.reason}</small><Diagnostic info={row.diagnostic}/></td></tr>)}</tbody></table></div>
      <div className="qc-row qc-footer"><button onClick={()=>setPreview(null)}>取消调整</button>
        <button className="qc-primary" disabled={!preview.preview_id || !preview.rows.some(row=>row.action==='change')} onClick={apply}>确认修改此计划 ROI</button></div></>}
      {receipts?.map((row,i)=><div className="qc-alert" role="status" key={i}>{row.id} · {roiStatus[row.status]||row.status}　{row.message}<Diagnostic info={row.diagnostic}/></div>)}
    </fieldset></section>;
}
