const receiptStages=new Set(['sending','submitted','unknown','published_pause_pending']);
const publishedStages=new Set(['published','paused','published_pause_pending']);
const pendingStages=new Set(['ready','needs_draft','pending']);
export const activityLabels={
  loading_batch:'读取本机已保存的批次',checking_plans:'核对本批已有计划',preparing_draft:'填写并核对本款草稿',
  opening_product:'核对商品选品页面',searching_product:'搜索商品 ID',selecting_product:'勾选目标商品',
  reading_accounts:'读取本款可选抖音号',selecting_accounts:'选择抖音号',adding_account:'添加抖音号',
  confirming_accounts:'确认所选抖音号',verifying_accounts:'核对草稿中的抖音号',
  filling_settings:'填写预算和投放设置',setting_option:'设置投放选项',filling_field:'填写计划字段',
  opening_materials:'打开商品素材面板',opening_videos:'打开当前抖音号的主页视频库',reading_videos:'读取主页视频库',selecting_video:'勾选主页视频',
  confirming_videos:'确认所选视频',verifying_videos:'核对已选视频',closing_materials:'关闭素材面板',
  verifying_draft:'复核本款草稿',checking_product:'核对本款最新计划',submitting:'提交计划',
  confirming_conflict:'处理投放互斥确认',checking_receipt:'读取官方发布回执',pausing_plan:'请求暂停此计划',checking_pause:'核对官方暂停状态',
  deferred:'记录本款处理结果',running_elsewhere:'等待正在执行本批的工具箱'
};
const stepPhases=new Set(Object.keys(activityLabels).filter(p=>!['loading_batch','checking_plans','deferred','running_elsewhere'].includes(p)));
const accountCounts=new Set(['reading_accounts','selecting_accounts','confirming_accounts','verifying_accounts']);
const materialPhases=new Set(['opening_materials','opening_videos','reading_videos','selecting_video','confirming_videos','verifying_videos','closing_materials']);
const text=value=>typeof value==='string'?value.trim():'';
const count=value=>Number.isSafeInteger(value) && value>=0;

export function actionProgress(phase,detail,accountNames){
  const fallback=Object.hasOwn(activityLabels,phase)?activityLabels[phase]:'';
  if(!stepPhases.has(phase) || !detail || typeof detail!=='object' || Array.isArray(detail))return {title:fallback,info:[]};
  const info=[],field=text(detail.label);
  const setting=phase==='setting_option',filling=phase==='filling_field';
  const value=typeof detail.value==='boolean'?(detail.value?'开启':'关闭'):text(detail.value);
  let title=fallback;
  if(field){
    if(setting)title=field.startsWith('确认')?field:'设置'+field;
    else if(filling)title='填写'+field;
    else if(!value)title=field;
  }
  const id=text(detail.account_id),name=text(detail.account_name) || (id && text(accountNames?.get(id)));
  if(id || name)info.push(name && id && name!==id?name+'（@'+id+'）':id?'@'+id:name);
  if(value){
    const label=setting?'目标值':filling?'填入值':field;
    info.push([label,value].filter(Boolean).join(' '));
  }
  const unit=phase==='adding_account'?'个号':phase==='selecting_video'?'条视频':'';
  const current=detail.current,total=detail.total;
  if(accountCounts.has(phase) && count(total) && (current===undefined || count(current) && current<=total)){
    info.push(current===undefined?'本次目标 '+total+' 个号':'当前选号 '+current+' / '+total+' 个');
  }else if(count(current) && current>0 && (!count(total) || total>=current)){
    info.push((unit?'第 ':'序号 ')+current+(count(total)?' / '+total:'')+(unit?' '+unit:''));
  }else if(current===undefined && count(total) && unit)info.push('共 '+total+' '+unit);
  if(count(detail.page) && detail.page>0)info.push('第 '+detail.page+' 页');
  if(id && materialPhases.has(phase)){
    if(count(detail.loaded))info.push('已加载 '+detail.loaded+
      (phase==='reading_videos' && count(total) && total>=detail.loaded?' / '+total:'')+' 条视频');
    else if(phase==='verifying_videos' && count(total))info.push('本次核对 '+total+' 条视频');
    if(count(detail.selected))info.push('已核实选中 '+detail.selected+' 条视频');
  }
  return {title,info};
}

export function itemActionHistory(activity,row){
  if(!row?.item_id || activity?.item_id!==row.item_id || activity.product_id && activity.product_id!==row.product_id || !Array.isArray(activity.steps))return [];
  return activity.steps.filter(step=>stepPhases.has(step?.phase));
}
export const batchTasks={start:'启动本批发布',preview:'生成整批发布预览',publish:'启动本批发布',publish_remaining:'发布本次选定的未发布计划',resume:'继续尚未提交的商品',retry_failed:'重试失败商品',
  resolve_conflicts:'单独处理已确认的互斥计划',recheck:'核对待复核商品',reconcile:'核对官方发布回执',skip_conflict:'在本批跳过商品',regroup_preview:'预览本批新建法',regroup:'保存本批新建法'};

export const batchRowId=row=>row?.item_id || row?.product_id;
const isDeliveryConflict=(row,legacy)=>row?.status==='delivery_conflict' || (legacy && row?.status==='needs_draft' &&
  !row.has_submission_evidence && !row.plan_id && row.message==='千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。');

export function batchLastStop(batch) {
  if(!batch?.last_stop_item_id)return null;
  const row=batch.rows.find(r=>batchRowId(r)===batch.last_stop_item_id);
  if(!row?.message || row.recheck_kind)return null;
  if(isDeliveryConflict(row,batch.conflict_count===undefined)){
    const marker='本次单独处理未完成。',index=row.message.indexOf(marker);
    const reason=index<0?'':row.message.slice(index+marker.length).trim();
    return reason?{row,reason,conflict:true}:null;
  }
  return row.status==='needs_draft'?{row,reason:row.message,conflict:false}:null;
}

export function rowSelection(rows,expected=false) {
  const grouped=rows.every(r=>typeof r.item_id==='string' && r.item_id);
  return {[expected?(grouped?'expected_item_ids':'expected_product_ids'):(grouped?'item_ids':'product_ids')]:rows.map(batchRowId)};
}

function budgetInCents(value) {
  const match=/^(\d+)(?:\.(\d{1,2}))?$/.exec(String(value));
  if(!match)return 0;
  const cents=Number(match[1])*100+Number((match[2] || '').padEnd(2,'0'));
  return Number.isSafeInteger(cents)?cents:0;
}

export function batchRemainingTarget(batch,progress,includeConflicts) {
  const groups=[[progress.queue,batch?.daily_budget_total],[progress.availableFailed,batch?.retry_daily_budget_total]];
  if(includeConflicts)groups.push([progress.availableConflicts,batch?.conflict_daily_budget_total]);
  const rows=groups.flatMap(([items])=>items.filter(row=>row.merchant_excluded!==true));
  const cents=budgetInCents(batch?.budget);
  const reported=includeConflicts?batch?.remaining_with_conflicts_count:batch?.remaining_count;
  const verified=Number.isSafeInteger(cents*rows.length) && (reported===undefined || reported===rows.length) &&
    groups.every(([items,total])=>!items.length || budgetInCents(total)===cents*items.length);
  return {rows,total:verified?(cents*rows.length/100).toFixed(2):null};
}

export function batchRunSelection(rows,unitBudget,totalBudget,mode='all',quantity='',selectedIds=[]) {
  const cents=budgetInCents(unitBudget);
  if(!rows.length || !cents || cents*rows.length!==budgetInCents(totalBudget))
    return {error:'当前商品数量与已存预算未能核实，请刷新本批进度。'};
  if(mode==='selected'){
    if(!selectedIds.length)return {error:'请勾选本次要处理的互斥计划。'};
    const ids=new Set(selectedIds),selected=rows.filter(row=>ids.has(batchRowId(row)));
    if(ids.size!==selectedIds.length || selected.length!==ids.size)
      return {error:'所选互斥计划的状态已变化，请重新勾选。'};
    return {count:selected.length,amount:cents*selected.length/100,payload:rowSelection(selected,true)};
  }
  const limit=mode==='all'?rows.length:mode==='three'?Math.min(3,rows.length):
    mode==='custom' && /^[1-9]\d*$/.test(String(quantity))?Number(quantity):0;
  if(!Number.isSafeInteger(limit) || limit<1 || limit>rows.length)
    return {error:'请输入 1 至 '+rows.length+' 之间的整数。'};
  return {count:limit,amount:cents*limit/100,payload:{...rowSelection(rows.slice(0,limit),true),
    ...(mode==='all'?{}:{run_limit:limit})}};
}

const targetKey=(product,accounts,name)=>JSON.stringify([product,[...accounts].sort(),name]);
export function initialPublishSelection(batch,targets,budget,roi) {
  const progress=batchProgress(batch);
  const expected=targets.map(r=>targetKey(r.product_id,r.account_ids,r.plan_name)).sort();
  const actual=progress.queue.map(r=>targetKey(r.product_id,r.account_ids || [],r.plan_name)).sort();
  const scope=batchRemainingTarget(batch,progress,false);
  if(batch.started || !batch.can_publish_remaining || progress.inconsistent ||
    budgetInCents(batch.budget)!==budgetInCents(budget) || Number(batch.roi)!==Number(roi) ||
    JSON.stringify(actual)!==JSON.stringify(expected) || scope.rows.length!==targets.length)
    throw Error('生成的批次与已确认的商品、抖音号或预算有差异。请核对发布预览。');
  return batchRunSelection(scope.rows,batch.budget,scope.total);
}

export function batchConsentScope(batch,kind,selection) {
  if(!batch || !kind || !selection?.payload)return '';
  const ids=selection.payload.expected_item_ids || selection.payload.expected_product_ids;
  const records=new Map(batch.rows.map(row=>[batchRowId(row),row]));
  const selected=ids.map(id=>records.get(id));
  if(selected.some(row=>!row))return '';
  return JSON.stringify([batch.account_id,batch.batch_id,kind,batch.budget,batch.roi,selection.amount,
    selection.payload.run_limit,selected.map(row=>[batchRowId(row),row.product_id,row.plan_name,row.status,
      row.account_ids || batch.product_accounts?.[row.product_id] || batch.account_ids,row.target_account_ids])]);
}

export function batchPublishPayload(kind,selection,accepted) {
  if(!selection?.payload || (kind==='resolve_conflicts' && accepted!==true))return null;
  return {...selection.payload,...(accepted===true?{accept_delivery_conflicts:true}:{})};
}

export function batchProgress(batch) {
  const rows=batch?.rows || [];
  const receipts=rows.filter(r=>receiptStages.has(r.status));
  const receiptProducts=new Set(receipts.map(r=>r.product_id));
  const hasHoldReport=batch?.held_count!==undefined;
  const held=rows.filter(r=>r.blocked_by_receipt===true);
  const hasEvidence=r=>r.has_submission_evidence===true || !!r.plan_id || receiptStages.has(r.status) || publishedStages.has(r.status);
  const unsubmitted=rows.filter(r=>!hasEvidence(r) &&
    (pendingStages.has(r.status) || r.status==='skipped' || r.has_submission_evidence===false));
  const published=rows.filter(r=>publishedStages.has(r.status));
  const review=rows.filter(r=>r.recheck_kind);
  const conflict=r=>isDeliveryConflict(r,batch?.conflict_count===undefined);
  const conflicts=rows.filter(conflict);
  const failed=rows.filter(r=>r.status==='product_failed');
  const eligible=r=>!hasEvidence(r) && !r.blocked_by_receipt && (!hasHoldReport ||
    (!r.merchant_excluded && !receiptProducts.has(r.product_id)));
  const availableFailed=failed.filter(eligible),availableConflicts=conflicts.filter(eligible);
  const queue=rows.filter(r=>['ready','needs_draft'].includes(r.status) && !r.recheck_kind && !conflict(r) && eligible(r));
  const deferred=queue.filter(r=>r.status==='needs_draft');
  const blocked=rows.filter(r=>!conflict(r) && (r.status==='needs_draft' || r.status==='product_failed' || r.status==='failed' || r.status==='review' || r.recheck_kind));
  const skipped=rows.filter(r=>r.status==='skipped' && !r.recheck_kind);
  const processed=new Set([...published,...receipts,...conflicts,...failed,...skipped]).size;
  const countedEvidence=rows.filter(hasEvidence).length;
  const evidence=batch?.submission_evidence_count ?? countedEvidence;
  const holdMismatch=hasHoldReport && (batch.held_count!==held.length || rows.some(r=>typeof r.blocked_by_receipt!=='boolean' ||
    typeof r.has_submission_evidence!=='boolean' || typeof r.item_id!=='string' || !r.item_id ||
    (r.blocked_by_receipt && hasEvidence(r)) || (!r.blocked_by_receipt && receiptProducts.has(r.product_id) && !hasEvidence(r) &&
      ['ready','needs_draft','product_failed','delivery_conflict'].includes(r.status))));
  const isolated=hasHoldReport && !holdMismatch;
  const inconsistent=holdMismatch || (!hasHoldReport && held.length>0) ||
    (batch?.receipt_pending_count!==undefined && batch.receipt_pending_count!==receipts.length) ||
    !Number.isInteger(evidence) || evidence!==countedEvidence ||
    rows.some(r=>r.has_submission_evidence===false && hasEvidence(r)) ||
    conflicts.some(hasEvidence) ||
    (batch?.publishable_count!==undefined && batch.publishable_count!==queue.length) ||
    (batch?.failed_count!==undefined && batch.failed_count!==failed.length) ||
    (batch?.conflict_count!==undefined && batch.conflict_count!==conflicts.length) ||
    (!batch?.activity && batch?.can_reconcile===true && !receipts.length);
  return {receipts,unsubmitted,published,review,blocked,skipped,failed,queue,conflicts,processed,evidence,inconsistent,
    availableFailed,availableConflicts,deferred,held,isolated,holdMismatch};
}

export function checkedBatch(data,owner,batchId) {
  if(!owner || !Array.isArray(data?.rows))throw Error('本机返回的批次进度不完整，请刷新本批进度。');
  if(batchId && batchId!==data.batch_id)throw Error('返回的批次编号与正在查看的批次不同，请重新读取当前批次。');
  if(!data.batch_id && !data.rows.length)return data;
  if(!data.batch_id || !data.rows.length)throw Error('本机返回的批次商品清单不完整，请刷新本批进度。');
  if(data.account_id!==owner)throw Error('返回记录属于其他广告账户，请核对当前投放户后刷新进度。');
  const hasItemIds=data.rows.some(r=>r?.item_id!==undefined);
  if(data.rows.some(r=>typeof r?.product_id!=='string' || !r.product_id || typeof r.status!=='string' ||
      (hasItemIds && (typeof r.item_id!=='string' || !r.item_id))) ||
    new Set(data.rows.map(batchRowId)).size!==data.rows.length)throw Error('批次中有计划状态缺失或记录重复，请刷新本批进度。');
  return data;
}

export function checkedRegroup(data,batch,independentIds,proposal) {
  checkedBatch(data,batch.account_id,batch.batch_id);
  if(JSON.stringify(data.account_ids)!==JSON.stringify(batch.account_ids) ||
    JSON.stringify(data.independent_account_ids)!==JSON.stringify(independentIds))
    throw Error('返回的计划分组与当前选择不一致，请重新预览。');
  const after=new Map(data.rows.map(r=>[r.item_id,r]));
  for(const row of batch.rows){
    if(row.regroupable!==false && !row.has_submission_evidence && !row.plan_id && !receiptStages.has(row.status) && !publishedStages.has(row.status))continue;
    const same=after.get(row.item_id);
    if(!same || row.product_id!==same.product_id || row.plan_id!==same.plan_id || row.plan_name!==same.plan_name ||
      row.status!==same.status || row.has_submission_evidence!==same.has_submission_evidence ||
      JSON.stringify(row.account_ids)!==JSON.stringify(same.account_ids))
      throw Error('需要保留的计划记录发生变化，请刷新本批进度后重新预览。');
  }
  if(proposal){
    const shape=record=>JSON.stringify([record.budget,record.daily_budget_total,record.publishable_count,record.rows.map(row=>
      [row.item_id,row.product_id,row.status,row.plan_name,row.group_kind,row.target_account_ids,row.account_ids])]);
    if(shape(data)!==shape(proposal))throw Error('保存结果与预览中的计划行或日预算不同，请核对本批最新进度。');
  }
  return data;
}
