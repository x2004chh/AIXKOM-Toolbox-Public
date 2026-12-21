import React from 'react';

export default function QianchuanTaskGuidance({row}){
  const guidance=row.guidance || {};
  const complete=['published','paused'].includes(row.status);
  const receipt=['sending','unknown','submitted','published_pause_pending'].includes(row.status);
  const reason=guidance.cause || row.diagnostic?.reason || row.message || (complete?'本机已核实官方计划。':'旧记录未保存具体原因。');
  const effect=guidance.effect || (complete?'已记录官方计划。':receipt?'已保留提交记录，同商品暂缓。':'本机已保留本条状态。');
  const solution=guidance.solution || row.diagnostic?.action || (complete?'当前无需处理。':receipt?'核对本批发布回执，确认官方结果。':'查看商品明细和本条诊断，确认原因后再处理。');
  return <details className="qc-task-guidance"><summary>原因与处理</summary>
    <dl>{[['原因',reason],['处理',effect],['解决办法',solution],['重试说明',guidance.retry_policy]].filter(([,value])=>value).map(([label,value])=>
      <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
  </details>;
}
