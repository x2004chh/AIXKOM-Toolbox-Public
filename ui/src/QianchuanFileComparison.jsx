import {checkedReply, staleReply} from './qianchuanReply';
import React,{useState} from 'react';

const fileLabels = {all:'全部结果', matched:'表内有计划', absent:'表内未见', review:'待核对'};
const viewLabels = {all:'全部结果', matched:'当前视图有计划', absent:'当前视图未见', review:'待核对'};
const pageSize = 20;

export default function QianchuanFileComparison({owner,ready,webReady, busy, run, call, products,selected,onSelect,replaceSelected,onImport}) {
  const [result,setResult] = useState(null);
  const [filter,setFilter] = useState('all');
  const [page,setPage] = useState(0);
  const current = result?.products === products ? result : null;
  const web = current?.mode === 'browser';
  const labels = web ? viewLabels : fileLabels;
  const matches = current?.rows || [];
  const absentIds = matches.filter(row=>row.status==='absent').map(row=>row.id);
  const visible = matches.filter(row => filter === 'all' || row.status === filter);
  function compare(mode) {
    const browser = mode === 'browser';
    run(browser?'正在已登录千川的商品视图逐个核对商品 ID…':'在本机核对商品清单与千川计划表…', async () => {
      const reply = await call(browser?'read_qianchuan_product_view':'compare_qianchuan_plan_file',{
        shop_products:products,...(owner?{expected_account_id:owner}:{})});
      if (checkedReply(reply,'无法核对所选商品。')===staleReply) return;
      const data = reply.data;
      if (data == null) return;
      if (!Array.isArray(data.items)) throw Error('比对结果不完整。');
      if(data.batch_review_saved)await onImport();
      setResult({mode,filename:data.filename,scope:data.scope,warnings:data.warnings,rows:data.items,products});
      setPage(0); setFilter('all');
    });
  }
  return <section className="qc-card" aria-label="千川计划核对">
    <div className="qc-row"><h2>辅助核对商品视图</h2><div className="qc-controls">
      <button className="qc-primary" disabled={!webReady || busy || !products.length} onClick={()=>compare('browser')}>从登录的千川核对计划</button>
      <button disabled={!ready || busy || !products.length} onClick={()=>compare('file')}>导入千川计划表比对</button></div></div>
    <p className="qc-help qc-summary">按上方清单的商品 ID 核对当前登录账户的千川商品视图。也可使用含商品 ID 和计划 ID 的本机表格。</p>
    {current && <>
      <p className="qc-help qc-summary">{current.filename} · 已比对 {matches.length} 款商品</p>
      {typeof current.scope === 'string' && current.scope && <p className="qc-help qc-summary">{current.scope}</p>}
      <p className="qc-help qc-summary">{web?'「当前视图未见」仍需检查其他广告账户、计划状态和筛选范围，再决定是否建计划。':'「表内未见」仅表示这份计划表中没有找到该商品的计划记录。'}</p>
      {(Array.isArray(current.warnings)?current.warnings:[]).map((line,i)=><p className="qc-alert" key={i}>{String(line)}</p>)}
      <div className="qc-counters">{Object.entries(labels).map(([key,label])=><button key={key} aria-pressed={filter===key} onClick={()=>{setFilter(key);setPage(0);}}>
        <span>{label}</span><strong>{key==='all'?matches.length:matches.filter(row=>row.status===key).length}</strong></button>)}</div>
      {web && <div className="qc-controls"><button disabled={busy || !absentIds.length} onClick={()=>{replaceSelected(absentIds);setFilter('absent');setPage(0);}}>仅勾选当前视图未见的 {absentIds.length} 款</button></div>}
      <div className="qc-scroll"><table><thead><tr><th>准备</th><th>商品</th><th>{web?'千川视图结果':'表内结果'}</th><th>计划 ID</th><th>说明</th></tr></thead><tbody>
        {visible.slice(page*pageSize,(page+1)*pageSize).map(row=><tr key={row.id}><td><input type="checkbox" disabled={busy} checked={selected.includes(row.id)} aria-label={'加入填写清单 '+row.id} onChange={()=>onSelect(row.id)}/></td><td>{row.name || row.id}<small>{row.id}</small></td>
          <td>{labels[row.status] || labels.review}{row.status==='matched' && <small>{row.card_coverage==='confirmed'?'商品卡覆盖已确认':'商品卡覆盖待核对'}</small>}</td><td>{(row.plan_ids || []).join('、') || '—'}</td><td>{row.reason || '—'}</td></tr>)}
        </tbody></table>{!visible.length && <p className="qc-empty">当前筛选下没有商品。</p>}</div>
      {visible.length>pageSize && <div className="qc-row qc-footer"><button disabled={page===0} onClick={()=>setPage(page-1)}>上一页</button>
        <span>{page+1} / {Math.ceil(visible.length/pageSize)}</span><button disabled={(page+1)*pageSize>=visible.length} onClick={()=>setPage(page+1)}>下一页</button></div>}
    </>}
  </section>;
}
