import Feedback from './Feedback.jsx';
import React,{useEffect,useMemo,useRef,useState} from 'react';
import {ArrowLeft,ArrowRight} from 'lucide-react';
import {selectedCoverage} from './qianchuanCoverage';
import {planAccountGroups} from './qianchuanPlanGroups';

const outcomes={all:'全部',create:'可新建',repair:'补到已有计划',covered:'已覆盖',pending:'待核对'};
const states={covered:'已覆盖',missing:'未建',review:'待核对'};
const sources={scan:'千川网页登录',web:'千川网页登录',api:'千川 API',dual:'千川 API 与网页登录联合核对',
  import:'导入的计划明细',mixed:'多次不同方式核对',legacy:'本机上次核对（未记录方式）'};
const perPage=20;
export const lookupSourceName=key=>sources[key] || sources.legacy;

function matches(row,kind) {
  if(kind==='create' || kind==='repair')return row[kind].length>0;
  return kind==='all' || !!row[kind];
}

function ProductEvidence({finding,authors}) {
  const row=finding.evidence;
  if(!row)return <small>尚无此款的计划记录。</small>;
  const {accounts,layout}=selectedCoverage(row,authors);
  const plans=row.productPlans?.ids || row.plan_ids || [];
  const productStatus=row.productPlans?.status || row.product_status;
  return <div className="qc-finding-evidence">
    {accounts.map(a=><div key={a.id}>{a.name || a.id} · {states[a.status]}</div>)}
    {layout && <small>{layout}</small>}
    <details><summary>查看核对明细</summary>
      <small>{plans.length?'商品计划 ID　'+plans.join('、'):productStatus==='none'?'本次范围内未见商品计划':'商品计划范围待核对'}</small>
      {accounts.filter(a=>a.plan_ids.length || a.reason).map(a=><small key={a.id}>{a.name || a.id}　{a.plan_ids.join('、')}{a.reason && '　'+a.reason}</small>)}
      {finding.sources.length>0 && <small>核对来源　{[...new Set(finding.sources.map(lookupSourceName))].join('、')}</small>}
      {finding.scope && <small>{finding.scope}</small>}
    </details>
  </div>;
}

export default function QianchuanLookupResults({resultRef,findings,authors,draft,selection,onSelection,busy,onPrepare,onBack,onExclude,exclusion,
  result,saved,filter,onFilter,page,onPage,renderRepair,onRetry,onReadRepairs,repairCount}) {
  const choices=draft?.rows || [],selected=choices.filter(p=>selection===null || selection.has(p.id));
  const selectedIds=new Set(selected.map(p=>p.id)),eligibleIds=new Set(choices.map(p=>p.id));
  const [excludeMode,setExcludeMode]=useState(false),[exclusionIds,setExclusionIds]=useState(new Set());
  const counts=useMemo(()=>Object.fromEntries(Object.keys(outcomes).map(key=>[key,findings.filter(row=>matches(row,key)).length])),[findings]);
  const visible=findings.filter(row=>matches(row,filter)),lastPage=Math.max(0,Math.ceil(visible.length/perPage)-1);
  const excludeTargets=findings.filter(row=>exclusionIds.has(row.id)).map(row=>row.id);
  const checked=excludeMode?exclusionIds:selectedIds;
  const toggleScope=excludeMode?visible.map(row=>row.id):[...eligibleIds];
  const checkedInScope=toggleScope.filter(id=>checked.has(id)).length;
  const allSelected=toggleScope.length>0 && checkedInScope===toggleScope.length;
  const selectAll=useRef(null);
  useEffect(()=>{if(selectAll.current)selectAll.current.indeterminate=checkedInScope>0 && !allSelected;},[checkedInScope,allSelected]);
  function toggleRows(ids,enabled) {
    const next=new Set(checked);
    for(const id of ids){if(enabled)next.add(id);else next.delete(id);}
    if(excludeMode)setExclusionIds(next);else onSelection(next);
  }
  function toggleExcludeMode(){setExclusionIds(new Set());setExcludeMode(mode=>!mode);}
  const shownPage=Math.min(page,lastPage);
  const actualSources=[...new Set(findings.flatMap(row=>row.sources).map(lookupSourceName))];
  if(!actualSources.length && result?.source)actualSources.push(lookupSourceName(result.source));
  const handles=new Map(authors.map(a=>[a.id,a.name || a.id]));
  const names=ids=>ids.map(id=>handles.get(id) || id).join('、');
  const planCount=selected.reduce((total,row)=>total+planAccountGroups(row.target_account_ids,draft.independent_account_ids).length,0);
  return <section className="qc-card qc-results qc-choose-products" ref={resultRef} aria-label="选择处理商品">
    <div className="qc-row"><div className="qc-step-title"><span aria-hidden="true">3</span><h2>筛选并排除商品</h2></div>
      <button type="button" className="qc-link" onClick={onBack}><ArrowLeft size={14}/>返回查漏条件</button></div>
    <p className="qc-finding-source">本次结果来源　{actualSources.join('、') || '尚无核对记录'}{saved && ' · 已从本机恢复'}{result?.complete===false && ' · 本次查询范围不完整'}</p>
    {result?.rateLimited && <p className="qc-alert">千川 API 已限流。当前有 {counts.pending} 款待核对。</p>}
    {(Array.isArray(result?.warnings)?result.warnings:[]).map((warning,i)=><p className="qc-alert" key={i}>{warning}</p>)}
    <div className="qc-counters" aria-label="按处理方式筛选">{Object.entries(outcomes).map(([key,label])=>
      <button type="button" key={key} aria-pressed={filter===key} onClick={()=>onFilter(key)}><span>{label}</span><strong>{counts[key]}</strong></button>)}</div>
    {excludeMode?<div className="qc-finding-action"><div><strong>选择要长期排除的商品</strong>
      <small>排除后，下次更新在售清单也会跳过这些商品。</small></div>
      <div className="qc-controls"><button type="button" disabled={busy} onClick={toggleExcludeMode}>取消批量排除</button>
        <button type="button" className="qc-primary" disabled={busy || !excludeTargets.length} onClick={async()=>{
          if(await onExclude(excludeTargets))toggleExcludeMode();
        }}>排除所选（{excludeTargets.length}款）</button></div></div>:
      <div className="qc-finding-action"><div>
        <strong>{selected.length?'已选 '+selected.length+' 款，准备 '+planCount+' 条计划':choices.length?'勾选本次要新建计划的商品':'本次没有已核实可新建的商品'}</strong>
        <small>{choices.length?'取消勾选只跳过本次。下一步可设置预算、ROI。':!findings.length?'本次商品列表已清空。':counts.repair?'在商品行处理需要补入已有计划的抖音号。':counts.pending?'待核对的商品可单独复查。':'所选抖音号已覆盖。'}</small>
      </div><div className="qc-controls">{onExclude && !!findings.length && <button type="button" disabled={busy} onClick={toggleExcludeMode}>批量排除</button>}
        <button type="button" className="qc-primary" disabled={busy || !selected.length}
          onClick={()=>{if(!busy && selected.length)onPrepare({...draft,rows:selected});}}>下一步：设置计划（{selected.length}款）<ArrowRight size={15}/></button></div></div>}
    {exclusion?.message && <p className="qc-help" role="status"><Feedback dismiss={exclusion.dismiss}>{exclusion.message}</Feedback></p>}
    {exclusion?.error && <p className="qc-alert error" role="alert">{exclusion.error}</p>}
    {!excludeMode && (counts.pending>0 && onRetry || repairCount>0 && onReadRepairs) && <div className="qc-finding-recheck">
      {counts.pending>0 && onRetry && <button type="button" disabled={busy} onClick={onRetry}>只复查待核对商品（{counts.pending}款）</button>}
      {repairCount>0 && onReadRepairs && <button type="button" disabled={busy} onClick={onReadRepairs}>核实可补号的原计划（{repairCount}款）</button>}
    </div>}
    <div className="qc-scroll"><table><thead><tr><th className="qc-finding-check"><input ref={selectAll} type="checkbox" checked={allSelected}
      aria-label={excludeMode?'选择当前筛选内所有商品用于排除':'全选本次可新建商品'} disabled={busy || !toggleScope.length} onChange={()=>toggleRows(toggleScope,!allSelected)}/></th>
      <th>商品</th><th>处理方式</th><th>所选抖音号</th>{(counts.repair>0 || onExclude) && <th>操作</th>}</tr></thead><tbody>
      {visible.slice(shownPage*perPage,(shownPage+1)*perPage).map(row=><tr key={row.id}>
        <td className="qc-finding-check"><input type="checkbox" aria-label={(excludeMode?'选择排除商品 ':'选择商品 ')+row.id} checked={checked.has(row.id)}
          disabled={busy || !excludeMode && !eligibleIds.has(row.id)} onChange={()=>toggleRows([row.id],!checked.has(row.id))}/></td>
        <td>{row.product.name || row.evidence?.name || '商品'}<small>{row.id}</small></td>
        <td className="qc-finding-outcome">{Object.entries(outcomes).filter(([k])=>k!=='all' && matches(row,k)).map(([key,label])=>
          <React.Fragment key={key}><strong>{label}</strong>{key==='create' && <small>{names(row.create)}</small>}
            {key==='repair' && <small>补入 {names(row.repair)}</small>}</React.Fragment>)}</td>
        <td><ProductEvidence finding={row} authors={authors}/></td>
        {(counts.repair>0 || onExclude) && <td>{row.repair.length>0 && !excludeMode && renderRepair(row)}
          {onExclude && !excludeMode && <button type="button" className="qc-link qc-finding-exclude" disabled={busy}
            aria-label={'排除该商品 '+row.id} onClick={()=>onExclude([row.id])}>排除该商品</button>}</td>}
      </tr>)}
    </tbody></table>{!visible.length && <p className="qc-empty">没有符合该筛选的商品。</p>}</div>
    {lastPage>0 && <div className="qc-row qc-footer"><button type="button" disabled={!shownPage} onClick={()=>onPage(shownPage-1)}>上一页结果</button>
      <span>{shownPage+1} / {lastPage+1}</span><button type="button" disabled={shownPage>=lastPage} onClick={()=>onPage(shownPage+1)}>下一页结果</button></div>}
  </section>;
}
