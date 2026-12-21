import React from 'react';
import {actionProgress,itemActionHistory} from './qianchuanWebBatchProgress';

const clock=new Intl.DateTimeFormat('zh-CN',{timeZone:'Asia/Shanghai',hour:'2-digit',minute:'2-digit',second:'2-digit',hourCycle:'h23'});
function time(at){
  if(typeof at!=='number' || !Number.isFinite(at) || at<=0)return '';
  const date=new Date(at*1000);
  return Number.isNaN(date.valueOf())?'':clock.format(date);
}

export function ActionInfo({items}){
  if(!items.length)return null;
  return <span className="qc-action-info">{items.map((value,i)=><span key={i}>{value}</span>)}</span>;
}

export default function QianchuanActionHistory({activity,row,accountNames}){
  const steps=itemActionHistory(activity,row);
  if(!steps.length)return null;
  return <details className="qc-action-history">
    <summary>本款操作记录 <small>{steps.length} 条</small></summary>
    <p>按动作开始时间倒序显示（北京时间），发布结果见官方回执。</p>
    <ol aria-label="本款操作记录，最新在前">{steps.map((step,i)=>{
      const action=actionProgress(step.phase,step.detail,accountNames),at=time(step.at);
      return <li key={i}><span className="qc-action-time">{at}</span>
        <div><strong>{action.title}</strong><ActionInfo items={action.info}/></div></li>;
    }).reverse()}</ol>
  </details>;
}
