import {Diagnostic} from './QianchuanDiagnostic';
import React,{useState} from 'react';

const states={pending:'等待中',reading:'读取中',complete:'已读取',partial:'需核对',failed:'读取失败',cancelled:'已停止'};
const pickerStates={product_unavailable:'本款不可选',product_no_match:'选品无匹配',product_search_unverified:'选品待核实',author_picker_unverified:'候选号待核实'};
const sources={api:'授权 API',web:'千川网页','web+api':'千川网页与 API'};

export default function QianchuanBatchRoster({roster,selection,authors,choose,ready,queue,job,busy,local,readMode,
  channel,hasWeb,hasApi,onChannel,message,diagnostic,onRead,onStop,login,fixedChannel=false}) {
  const [needsOnly,setNeedsOnly]=useState(false);
  const running=job?.state==='running';
  const checked=new Set(selection);
  const counts=new Map(roster.people.map(p=>[p.id,p]));
  const people=authors || roster.people;
  const known=new Map(people.map(p=>[p.id,p.name]));
  const display=id=>known.get(id) || id;
  const visible=needsOnly ? roster.rows.filter(row=>!row.productOutcome && (row.needsRetry || row.groups.some(g=>!g.effective.length))) : roster.rows;
  const all=people.length>0 && people.every(p=>checked.has(p.id));
  const hasRecords=queue.saved.length+queue.read.length+queue.held.length>0;
  const untouched=queue.pending.length;
  const deferred=queue.held.length;
  const restored=roster.rows.filter(r=>r.previewOnly).length;
  const channelName=channel==='web'?'千川网页':'授权 API';
  const canRead=ready && !busy && local.loaded;
  const requests=job?.rows.filter(r=>r.read_attempted===true).length;
  const undispatched=job?.rows.filter(r=>r.undispatched===true).length;
  return <div className="qc-roster" aria-label="整批可选抖音号">
    <div className="qc-row"><div className="qc-step-title"><span>1</span><h2>读取并选择投放账号</h2></div>
      <div className="qc-controls">{untouched>0 && <button className="qc-primary" disabled={!canRead} onClick={()=>onRead(queue.pending)}>
        {untouched===roster.rows.length && channel!=='api'?'一键读取整批可选抖音号':'只读待补查的 '+untouched+' 款'}</button>}
      {deferred>0 && <button disabled={!canRead} onClick={()=>onRead(queue.held,true)}>重试未完成的 {deferred} 款</button>}
      </div></div>
    <p className="qc-help qc-summary" role="status">{local.loaded || hasRecords?
      '共 '+roster.rows.length+' 款 · 沿用本机记录 '+queue.saved.length+' 款 · 本次已查 '+queue.read.length+' 款 · 首次待查 '+untouched+' 款 · 未完成暂缓 '+deferred+' 款':
      local.error?'本机资格记录尚未载入。':local.needsOwner?'选择投放户后可载入本机的选号记录。':'正在读取本机保存的选号记录…'}</p>
    {local.error && <p className="qc-alert error" role="alert">{local.error} <button onClick={local.retry}>重读本机记录</button></p>}
    {readMode==='api' && <p className="qc-help">打开此页只读取本机记录。点击补查、重试或重新核实后才会使用千川 API 额度。</p>}
    {deferred>0 && <p className="qc-help">上次失败、停止或仍待核对的商品已保留。点击「重试未完成的 {deferred} 款」后会再次读取。</p>}
    {restored>0 && <p className="qc-help">{restored} 款保留了上次批次的选号，可直接带入预览，账号资格在提交前逐款核实。</p>}
    {job && <div className="qc-roster-progress"><div className="qc-row"><span role="status">{running?(job.cancel_requested?'正在停止':'正在读取'):job.state==='cancelled'?'已停止读取':'读取结束'} · {job.processed} / {job.total} 款</span>
      {running && <button disabled={job.cancel_requested} onClick={onStop}>停止读取</button>}</div>
      <progress aria-label="整批读取进度" max={Math.max(1,job.total)} value={Math.min(job.processed,job.total)}/>
      {job.rows.some(r=>typeof r.read_attempted==='boolean') && <small>本次已向{sources[job.read_mode] || '千川'}发起 {requests} 款读取{undispatched?'，另有 '+undispatched+' 款暂未发出请求':''}。</small>}</div>}
    {!readMode && login}
    {message && <div className="qc-alert error" role="alert">{message}<Diagnostic info={diagnostic}/></div>}
    {!!people.length && <><div className="qc-row"><strong>整批投放抖音号</strong>
      <button onClick={()=>choose(all?[]:people.map(p=>p.id))}>{all?'取消全选':'全选抖音号'}</button></div>
      <div className="qc-roster-accounts">{people.map(p=><label className="qc-check" key={p.id}><input type="checkbox" aria-label={'整批选号 '+p.name+' '+p.id}
        checked={checked.has(p.id)} onChange={()=>choose(checked.has(p.id)?selection.filter(id=>id!==p.id):[...selection,p.id])}/>
        <span>{p.name}<small>{p.id}</small></span><span className="qc-tag">{roster.rows.some(r=>r.complete || r.selectedProof)?(counts.get(p.id)?.count || 0)+' 款已核实可用':'待核实可用范围'}
          {!!counts.get(p.id)?.previousCount && ' · '+counts.get(p.id).previousCount+' 款沿用上次选择'}</span></label>)}</div></>}
    {roster.ownerConflict && <p className="qc-alert" role="alert">本批结果涉及多个广告账户，请点「更换登录」，选定同一广告账户后重新读取。</p>}
    {roster.rows.some(r=>r.entry) && <details className="qc-batch-fold"><summary>查看各款选号明细 <small>{roster.rows.length} 款</small></summary>
      <div className="qc-row"><strong>各款实际使用的抖音号</strong>
        <label className="qc-check"><input type="checkbox" checked={needsOnly} onChange={e=>setNeedsOnly(e.target.checked)}/>只看待处理商品</label></div>
      <div className="qc-scroll qc-roster-table"><table><thead><tr><th>商品</th><th>读取结果</th><th>实际选号</th><th>处理</th></tr></thead><tbody>
        {visible.map(r=>{
          const record=r.entry,status=record?.status || (r.complete?'complete':'');
          const code=record?.diagnostic?.code;
          const reason=r.needsRetry?record?.diagnostic:null;
          const held=queue.held.includes(r.id);
          const label=record?.cache_source==='attempt' && status==='cancelled'?'上次已停止':record?.undispatched?'尚未发出请求':r.productOutcome?pickerStates[r.productOutcome]
            :r.complete && r.groups.length>1?'可准备 '+r.groups.filter(g=>g.effective.length).length+' / '+r.groups.length+' 条计划'
            :r.selectedProof?(record.legacy_origin==='saved_selection'?'上次批次已选':'上次已核实所选号'):r.complete?(r.effective.length?'所选号已核实':!selection.length?'名单已读取':r.needsRetry?'所选号待核实':'所选号不可用')
            :pickerStates[code] || states[status] || '未读取';
          let selectionText=r.effective.map(display).join('、');
          if(!selectionText){
            if(r.productOutcome)selectionText='本次跳过该商品';
            else if(!r.complete)selectionText=['failed','partial','cancelled'].includes(status)?'候选号待核实':'等待读取可选号';
            else if(!selection.length)selectionText='尚未选号';
            else selectionText='本款暂不加入计划';
          }
          return <tr key={r.id}><td>{r.name || r.id}<small>{r.id}</small></td>
            <td>{label}{r.complete && <small>{r.eligible.length} 个号可投{sources[record?.source]?' · '+sources[record.source]:''}</small>}{r.selectedProof && <small>仅限上次选定的这组抖音号</small>}
              {((!r.complete && !r.selectedProof) || held) && record?.message && <small>{record.message}</small>}</td>
            <td>{selectionText}{r.issues.map(issue=><small key={issue.id}>{issue.id} · {issue.reason}</small>)}</td>
            <td>{reason && <Diagnostic info={reason}/>} {!running && (held || r.productOutcome || r.selectedProof)?<button disabled={!canRead} onClick={()=>onRead([r.id],true)}>{held?'重试本款':'重新检查资格'}</button>:!reason && '—'}</td></tr>;
        })}</tbody></table>{!visible.length && <p className="qc-empty">当前没有待处理商品。</p>}</div></details>}
    <details className="qc-batch-fold"><summary>{fixedChannel?'重新核实本批选号':'读取方式与重新核实'} <small>{readMode && channelName}</small></summary>
      <div className="qc-controls">{!fixedChannel && channel!=='api' && hasApi && <button onClick={()=>onChannel('api')} disabled={busy}>改用授权 API</button>}
        {!fixedChannel && channel!=='web' && hasWeb && <button onClick={()=>onChannel('web')} disabled={busy}>改用千川网页</button>}
        {hasRecords && <button disabled={!canRead} onClick={()=>onRead(roster.rows.map(r=>r.id),true)}>重新核实全部 {roster.rows.length} 款</button>}
        {readMode && login}</div></details>
  </div>;
}
