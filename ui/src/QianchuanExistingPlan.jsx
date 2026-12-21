import {Diagnostic} from './QianchuanDiagnostic';
import React from 'react';

const labels={prepared:'已准备，等待确认保存',updated:'已保存并核对',unchanged:'无需更改',review:'待人工核对',unknown:'保存结果待核对'};
const idPattern=/^[1-9]\d{5,19}$/;
export function repairOptions(row,accounts) {
  const options=new Map(),known=new Map(accounts.map(a=>[a.id,a.name]));
  for(const option of Array.isArray(row?.repair_options)?row.repair_options:[]) {
    if(typeof option?.plan_id!=='string' || !idPattern.test(option.plan_id) || typeof option.advertiser_id!=='string' ||
       !/^[1-9]\d{4,19}$/.test(option.advertiser_id) || !known.has(option.source_account_id) || !known.has(option.target_account_id) ||
       option.source_account_id===option.target_account_id)continue;
    const key=JSON.stringify([option.advertiser_id,option.plan_id,option.source_account_id,option.target_account_id]);
    options.set(key,{key,plan_id:option.plan_id,advertiser_id:option.advertiser_id,source_account_id:option.source_account_id,
      target_account_id:option.target_account_id,source_name:known.get(option.source_account_id),target_name:known.get(option.target_account_id)});
  }
  return [...options.values()];
}

export function RepairChoice({row,busy,blocked,pendingFor,choice,onChoice,onPrepare}) {
  const options=row.repairs;
  if(!options.length)return <span className="qc-help">—</span>;
  const picked=options.length===1?options[0]:options.find(o=>o.key===choice);
  const pending=picked && pendingFor(picked);
  return <div className="qc-repair-choice">
    {options.length>1 && <label>选现有计划<select aria-label={'选择商品 '+row.id+' 要补号的已有计划'} value={choice || ''} disabled={busy || blocked} onChange={e=>onChoice(e.target.value)}>
      <option value="">请选择计划 ID</option>{options.map(o=><option key={o.key} value={o.key}>计划 {o.plan_id} · 广告账户 {o.advertiser_id} · 补 {o.target_name}</option>)}
    </select></label>}
    {picked && <small>计划 {picked.plan_id}<br/>保留 {picked.source_name}，补入 {picked.target_name}</small>}
    {pending && <small>该商品和目标号的原计划 {pending.plan_id} 正在等待核对。</small>}
    <button className="qc-primary" disabled={busy || blocked || !picked || !!pending} onClick={()=>onPrepare(row,picked)}>给已有计划补号和视频</button>
  </div>;
}

export function RepairReceipt({record,accounts,allowed,coveredPlans,busy,ready,onConfirm,onReconcile,onRestore}) {
  const names=new Map(accounts.map(a=>[a.id,a.name]));
  const renderName=id=>names.has(id)?names.get(id)+'（'+id+'）':id || '待核对';
  return <div className="qc-existing-receipt" aria-label="已有计划补号回执">
    {!record && <button disabled={!ready || busy} onClick={onRestore}>查看最近补号回执</button>}
    {record && <><div className="qc-row"><h3>已有计划补号回执</h3><strong>{coveredPlans?'目标号已覆盖，旧预览已停用':labels[record.status] || labels.review}</strong></div>
      {record.plan_id && <p className="qc-summary">计划 {record.plan_id} · 商品 {record.product_id}{record.advertiser_id && ' · 广告账户 '+record.advertiser_id}</p>}
      {coveredPlans ? <p className="qc-summary">查漏已在计划 {coveredPlans.join('、')} 中找到本商品和目标号 {renderName(record.target_account_id)}。</p> : <>
      {record.source_account_id && <p>保留 {renderName(record.source_account_id)}，补入 {renderName(record.target_account_id)}。</p>}
      {record.product_id && <p className="qc-summary">目标号可选主页视频 {Number.isInteger(record.video_count) && record.video_count>=0?record.video_count+' 条':'待核对'}。{record.video_count===0?'本次只补号，原计划继续沿用当前投放状态。':''}</p>}
      {Array.isArray(record.added_video_ids) && record.added_video_ids.length>0 && <details><summary>{record.status==='prepared'?'待保存':'本次记录'}的视频 ID（{record.added_video_ids.length} 条）</summary>
        <p className="qc-wrap">{record.added_video_ids.join('、')}</p></details>}
      {record.message && <p className="qc-help qc-summary">{record.message}</p>}<Diagnostic info={record.diagnostic}/>
      {record.status==='prepared' && !allowed && <p className="qc-help qc-summary">请重新查询此商品与抖音号，核对同一条已有计划后再保存。</p>}</>}
      <div className="qc-controls">
        {record.status==='prepared' && !coveredPlans && <button className="qc-primary" disabled={!allowed || !ready || busy || !record.ticket_id} onClick={onConfirm}>确认保存补号和视频到此计划</button>}
        {record.ticket_id && !coveredPlans && ['unknown','review','prepared'].includes(record.status) && <button disabled={!ready || busy} onClick={onReconcile}>仅核对本次补号回执</button>}
        <button disabled={busy || !ready} onClick={onRestore}>查看最近补号回执</button>
      </div></>}
  </div>;
}
