export function importSelection(items) {
  return new Set(items.filter(i=>i.applicable&&!i.conflict&&!i.applied&&i.selected).map(i=>i.id));
}
export function toggleImport(items,selected,id) {
  const next=new Set(selected), item=items.find(i=>i.id===id);
  if(!item?.applicable||item.applied)return next;
  if(next.has(id)){
    next.delete(id);
    for(const other of items)if(other.dependencies?.includes(id))next.delete(other.id);
  }
  else {
    for(const other of items)if(other.table===item.table&&other.key===item.key)next.delete(other.id);
    for(const dependency of item.dependencies||[]){
      const asset=items.find(i=>i.id===dependency);
      if(!asset?.applicable)return new Set(selected);
      for(const other of items)if(other.table===asset.table&&other.key===asset.key)next.delete(other.id);
      if(!asset.applied)next.add(dependency);
    }
    next.add(id);
  }
  for(const row of items)if(next.has(row.id)&&(row.dependencies||[]).some(dep=>!next.has(dep)&&!items.find(i=>i.id===dep)?.applied))next.delete(row.id);
  return next;
}
export async function importDecision(call,decision) {
  if(!['defer','decline'].includes(decision))throw new Error('未知导入操作');
  return call(`upgrade_import_${decision}`);
}
const preferenceNames={palette:'配色',template:'投放模板',catalog:'商品清单',authors:'选号偏好',product_ids:'商品选择',last_review:'上次核对',plan_import:'计划导入记录',campaign_switches:'投放开关',campaign_switch_times:'开关选择时间',douyin_accounts:'抖音号列表',batch_create:'建计划草稿',gap_fill:'补漏草稿'};
export function importLabel(item) {
  const p=item.payload||{};
  if(item.table==='qc_preferences')return `${preferenceNames[p.name]||'千川偏好'}${p.account?' · '+p.account:''}`;
  if(item.table==='qc_excluded_products')return `排除商品 · ${p.name||p.id||item.key}`;
  if(item.table==='qc_product_styles')return `商品货号 · ${p.product||item.key} · ${p.correction||p.code||'暂无货号'}`;
  if(item.table==='preferences.json')return `${item.key==='theme'?'主题':'减少动效'} · ${String(p)}`;
  if(item.table==='session.json')return `输出文件夹 · ${p}`;
  if(item.table==='watermarks.json')return `水印素材 · ${p.name||item.key}`;
  if(item.table==='watermark_presets.json')return `水印预设 · ${p.name||item.key}`;
  if(item.table==='platform_rules.json')return `平台规格 · ${item.key} · ${p.width}×${p.height} · ${p.max_kb} KB`;
  return item.key;
}
