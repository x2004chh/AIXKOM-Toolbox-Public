import React from 'react';
import {planAccountGroups} from './qianchuanPlanGroups';

export default function QianchuanPlanGrouping({accounts,independentIds=[],onChange,disabled=false}) {
  if(!accounts?.length)return null;
  const selected=accounts.map(a=>a.id);
  const separate=new Set(independentIds.filter(id=>selected.includes(id)));
  const groups=planAccountGroups(selected,[...separate]);
  return <fieldset className="qc-plan-grouping" disabled={disabled}>
    <legend>单独建计划的抖音号</legend>
    <p>勾选的号各建一条，其余所选号合建一条。</p>
    <div>{accounts.map(account=><label className="qc-check" key={account.id}><input type="checkbox" checked={separate.has(account.id)}
      aria-label={'为'+(account.name || account.id)+'单独建计划'} onChange={e=>{
        const next=new Set(separate);if(e.target.checked)next.add(account.id);else next.delete(account.id);
        onChange(selected.filter(id=>next.has(id)));
      }}/>{account.name || account.id}</label>)}</div>
    <small>{groups.length===1 && !separate.size?'当前合建 1 条。':'每款最多 '+groups.length+' 条计划。'}</small>
  </fieldset>;
}
