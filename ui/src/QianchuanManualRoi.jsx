import {bridgeError} from './QianchuanDiagnostic';
import React,{useEffect,useState} from 'react';

const beijing = new Intl.DateTimeFormat('zh-CN',{
  timeZone:'Asia/Shanghai',year:'numeric',month:'2-digit',day:'2-digit',
  hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false,
});
const pad = n => String(n).padStart(2,'0');

export default function QianchuanManualRoi({active, ready, busy, call, run}) {
  const [id,setId] = useState(''), [record,setRecord] = useState(null);
  const [error,setError] = useState(''), [revision,setRevision] = useState(0);
  const [now,setNow] = useState(Date.now);
  const planId = id.trim(), valid = /^[1-9][0-9]*$/.test(planId);
  const state = record?.plan_id === planId ? record : null;
  const seconds = state ? Math.max(0, Math.ceil((state.expires-now)/1000)) : 0;
  function display(data) {
    if (!data || String(data.plan_id)!==planId || !Number.isFinite(data.remaining_seconds)) throw Error('未取得该计划的有效计时记录。');
    const time = Date.now();
    setNow(time);setError('');
    setRecord({...data,plan_id:planId,expires:time + Math.max(0,data.remaining_seconds)*1000});
  }
  useEffect(()=>{
    setError('');setRecord(null);
    if (!active || !ready || !valid) return;
    let current = true;
    const timer = setTimeout(async ()=>{
      try {
        const reply = await call('qianchuan','manual_roi_status',{plan_id:planId});
        if (!current) return;
        if (!reply?.ok) throw bridgeError(reply,'读取计时失败。');
        display(reply.data);
      } catch(err) {if(current)setError(err.message);}
    },250);
    return ()=>{current=false;clearTimeout(timer);};
  },[planId,valid,ready,active,revision,call]);
  const counting = seconds>0;
  useEffect(()=>{
    if (!active || !counting) return;
    const timer=setInterval(()=>setNow(Date.now()),1000);
    return ()=>clearInterval(timer);
  },[active,counting]);
  function recordChange() {
    run('记录手动修改时间…',async ()=>{
      try {
        const result=await call('qianchuan','manual_roi_record',{plan_id:planId});
        if (!result?.ok) throw bridgeError(result,'记录失败。');
        display(result.data);
      } catch(err) {
        setRevision(n=>n+1);
        throw err;
      }
    });
  }
  return <section className="qc-card" aria-label="后台手改 ROI 计时"><h2>后台手改 ROI 计时</h2>
    <p className="qc-help qc-summary">在千川后台实际改完 ROI 后，按计划 ID 记录时间。工作台会提示 1 小时冷却，独立打开的官方页面仍可自行操作。</p>
    <div className="qc-controls"><label>后台计划 ID<input value={id} onChange={e=>setId(e.target.value)} inputMode="numeric" spellCheck="false" autoComplete="off" disabled={busy} placeholder="输入完整计划 ID"/></label>
      <button className="qc-primary" disabled={!active || !ready || busy || !state || counting} onClick={recordChange}>记录刚在后台改过</button></div>
    {planId && !valid && <p className="qc-help">请输入完整的数字计划 ID。</p>}
    {error && <p className="qc-alert error" role="alert">{error} <button onClick={()=>setRevision(n=>n+1)}>重新查询</button></p>}
    {state && (state.unlock_at > 0 ? <p className="qc-alert">{counting ? '冷却倒计时 '+pad(Math.floor(seconds/3600))+':'+pad(Math.floor(seconds%3600/60))+':'+pad(seconds%60) : '冷却已结束'}
      {' · 北京时间 '+beijing.format(state.unlock_at*1000)+' 可再改'}</p> : <p className="qc-help">该计划暂无手改 ROI 记录。</p>)}
  </section>;
}
