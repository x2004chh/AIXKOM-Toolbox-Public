import React from 'react';

export {bridgeError} from './qianchuanReply';

export function Diagnostic({info,onSettings}) {
  if(!info)return null;
  const facts=[['处理阶段',info.stage],['商品 ID',info.product_id],['计划 ID',info.plan_id],['原因',info.reason],['诊断代码',info.code]];
  return <div className="qc-diagnostic">
    {info.recovery && <p>{info.recovery}</p>}
    {onSettings && info.next_action==='check_settings' && <button onClick={onSettings}>定位投放设置</button>}
    <details><summary>查看诊断详情</summary><dl>{facts.filter(([,value])=>value).map(([label,value])=><div key={label}><dt>{label}</dt><dd>{String(value)}</dd></div>)}</dl></details>
  </div>;
}
