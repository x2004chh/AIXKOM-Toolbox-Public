import React,{useEffect,useRef,useState} from 'react';
import {ArrowRight,X} from 'lucide-react';
import {lookupSourceName} from './QianchuanLookupResults';

const states={all:'全部',covered:'已建',partial:'部分已建',missing:'未建',review:'待核对'};

export default function QianchuanSavedReview({record,excluded,allowContinue,onContinue,onClose}) {
  const dialog=useRef(null);
  const [state,setState]=useState('all'),[search,setSearch]=useState('');
  useEffect(()=>{const el=dialog.current;el.showModal();return ()=>{if(el.open)el.close();};},[]);
  const term=search.trim().toLowerCase();
  const items=record.items.filter(p=>!excluded.has(p.id));
  const status=p=>p.blocked?'review':p.status;
  const shown=items.filter(p=>(state==='all' || status(p)===state) &&
    (!term || [p.id,p.name,...(p.plan_ids || [])].some(v=>v?.toLowerCase().includes(term))));
  const stamp=new Date(record.at*1000).toLocaleString('zh-CN',{hour12:false});
  return <dialog className="qc-catalog-dialog" ref={dialog} aria-label="已保存的计划核对表" onCancel={onClose}>
    <header className="qc-catalog-heading"><div><h2>上次商品计划核对</h2><small>投放户 {record.owner} · {stamp} · {items.length} 款</small></div>
      <button aria-label="关闭核对表" onClick={onClose}><X size={18}/></button></header>
    <p className="qc-catalog-message">核对来源　{[...new Set(items.map(row=>lookupSourceName(row.source || record.source)))].join('、') || lookupSourceName(record.source)}</p>
    <div className="qc-catalog-tools qc-controls">
      <input aria-label="搜索已核对的商品或计划" value={search} placeholder="商品名称、商品 ID 或计划 ID" onChange={e=>setSearch(e.target.value)}/>
      {Object.entries(states).map(([k,label])=><button key={k} aria-pressed={state===k} onClick={()=>setState(k)}>
        {label}（{k==='all'?items.length:items.filter(p=>status(p)===k).length}）</button>)}</div>
    <div className="qc-catalog-table qc-saved-table"><table><thead><tr><th>商品</th><th>所选号结果</th><th>商品计划</th>
      {record.accounts.map(a=><th key={a.id}>{a.name}</th>)}</tr></thead><tbody>
      {shown.map(p=><tr key={p.id}><td>{p.name}<small>{p.id}</small></td><td>{states[status(p)] || '待核对'}<small>{lookupSourceName(p.source || record.source)}</small></td>
        <td>{p.plan_ids?.length?p.plan_ids.join('、'):p.product_status==='none'?'本次范围内未见计划':'待核对'}</td>
        {record.accounts.map(a=>{const m=p.accounts.find(x=>x.id===a.id);return <td key={a.id}>{states[m?.status] || '待核对'}
          {m?.plan_ids.map(id=><small key={id}>{id}</small>)}</td>;})}</tr>)}
    </tbody></table>{!shown.length && <p className="qc-empty">没有符合条件的商品。</p>}</div>
    {allowContinue && <div className="qc-controls qc-footer">
      <button type="button" className="qc-primary" onClick={onContinue}>继续选择处理商品<ArrowRight size={14}/></button></div>}
  </dialog>;
}
