import Feedback from './Feedback.jsx';
import {useFeedback} from './useFeedback.js';
import React,{useEffect,useMemo,useRef,useState} from 'react';
import {Search,X} from 'lucide-react';
import {parseProductIds} from './qianchuanCatalog';

const pageSize=50;

export default function QianchuanCatalog({products,library,onChange,onClose}) {
  const dialog=useRef(null),saving=useRef(false),selectPage=useRef(null);
  const [tab,setTab]=useState(products.some(p=>!library.excluded.has(p.id))?'included':library.excluded.size?'excluded':'included');
  const [search,setSearch]=useState(''),[page,setPage]=useState(0),[marked,setMarked]=useState(new Set());
  const [paste,setPaste]=useState(''),[working,setWorking]=useState(false),[feedback,setFeedback,dismissFeedback]=useFeedback('', undefined, '千川乘方'),[error,setError]=useState('');
  const active=tab==='included';
  const byId=useMemo(()=>new Map(products.map(p=>[p.id,p])),[products]);
  const included=useMemo(()=>products.filter(p=>!library.excluded.has(p.id)),[products,library.excluded]);
  const excluded=useMemo(()=>library.excluded_products.map(row=>byId.get(row.id) || row),[byId,library.excluded_products]);
  const term=search.trim().toLowerCase();
  const rows=(active?included:excluded).filter(p=>!term || [p.id,p.name,p.product_code].some(s=>s?.toLowerCase().includes(term)));
  const pages=Math.max(1,Math.ceil(rows.length/pageSize)),currentPage=Math.min(page,pages-1);
  const visible=rows.slice(currentPage*pageSize,(currentPage+1)*pageSize);
  const markedCount=visible.filter(p=>marked.has(p.id)).length;
  useEffect(()=>{
    const el=dialog.current;
    el.showModal();
    return ()=>{if(el.open)el.close();};
  },[]);
  useEffect(()=>{if(selectPage.current)selectPage.current.indeterminate=markedCount>0 && markedCount<visible.length;},[markedCount,visible.length]);
  function mark(ids,checked) {
    setMarked(previous=>{
      const next=new Set(previous);
      for(const id of ids){if(checked)next.add(id);else next.delete(id);}
      return next;
    });
  }
  function changeTab(next) {setTab(next);setPage(0);setMarked(new Set());setSearch('');setError('');}
  async function apply(action,ids,fromPaste=false) {
    if(saving.current || !ids.length)return;
    saving.current=true;setWorking(true);setError('');setFeedback('');
    try {
      const changed=await onChange(action,ids);
      const skipped=ids.length-changed;
      setFeedback(action==='exclude'?'已排除 '+changed+' 款。'+(skipped?skipped+' 款此前已排除。':''):
        '已恢复 '+changed+' 款。当前清单中的商品已可参与查漏。');
      setMarked(new Set());if(fromPaste)setPaste('');
    } catch(err){setError(err.message || '保存失败，请重试。');}
    finally{saving.current=false;setWorking(false);}
  }
  function submitIds(event) {
    event.preventDefault();
    try {const ids=parseProductIds(paste);if(!ids.length)throw Error('请先粘贴商品 ID。');apply('exclude',ids,true);}
    catch(err){setFeedback('');setError(err.message);}
  }
  return <dialog className="qc-catalog-dialog" ref={dialog} aria-labelledby="qc-catalog-title"
    onCancel={event=>{event.preventDefault();if(!saving.current)onClose();}}>
    <header className="qc-catalog-heading"><div><h2 id="qc-catalog-title">商品清单</h2>
      <p>本清单共 {products.length} 款 · {included.length} 款参与查漏。排除记录按商品 ID 保存在本机，各投放户共用。</p></div>
      <button type="button" aria-label="关闭商品清单" disabled={working} onClick={onClose}><X size={18}/></button></header>
    <div className="qc-catalog-tools"><div className="qc-catalog-tabs" aria-label="商品范围">
      <button aria-pressed={active} disabled={working} onClick={()=>changeTab('included')}>参与查漏（{included.length}）</button>
      <button aria-pressed={!active} disabled={working} onClick={()=>changeTab('excluded')}>已排除（{excluded.length}）</button></div>
      <label className="qc-catalog-search"><Search size={16}/><input type="search" aria-label="搜索商品名称、货号或 ID" placeholder="搜索商品名称、货号或 ID"
        value={search} disabled={working} onChange={e=>{setSearch(e.target.value);setPage(0);setMarked(new Set());}}/></label></div>
    <details className="qc-catalog-paste"><summary>粘贴商品 ID 批量排除</summary><form onSubmit={submitIds}>
      <textarea aria-label="要排除的商品 ID" placeholder="多个 ID 可用换行、空格或逗号分隔" rows={2} value={paste} disabled={working} onChange={e=>setPaste(e.target.value)}/>
      <button disabled={working || !paste.trim()}>排除这些 ID</button></form></details>
    {(feedback || error) && <p className={'qc-catalog-message'+(error?' error':'')} role={error?'alert':'status'}>{error || <Feedback dismiss={dismissFeedback}>{feedback}</Feedback>}</p>}
    <div className="qc-catalog-table"><table><thead><tr>
      <th><input ref={selectPage} type="checkbox" aria-label="勾选本页商品" checked={!!visible.length && markedCount===visible.length} disabled={working || !visible.length} onChange={e=>mark(visible.map(p=>p.id),e.target.checked)}/></th>
      <th>商品名称</th><th>商品 ID</th><th>货号</th><th>操作</th></tr></thead><tbody>
      {visible.map(p=><tr key={p.id}><td><input type="checkbox" aria-label={'勾选商品 '+p.id} checked={marked.has(p.id)} disabled={working} onChange={e=>mark([p.id],e.target.checked)}/></td>
        <td>{p.name || '未记录名称'}{!byId.has(p.id) && <small>当前清单未收录</small>}</td><td className="qc-catalog-id">{p.id}</td>
        <td>{p.product_code || '—'}</td><td><button className="qc-link" disabled={working} aria-label={(active?'排除 ':'恢复 ')+p.id}
          onClick={()=>apply(active?'exclude':'restore',[p.id])}>{active?'排除':'恢复'}</button></td></tr>)}
    </tbody></table>{!rows.length && <p className="qc-empty">{term?'没有匹配的商品。':active?'当前没有参与查漏的商品。':'还没有排除商品。'}</p>}</div>
    <footer className="qc-catalog-footer"><button className="qc-primary" disabled={working || !marked.size} onClick={()=>apply(active?'exclude':'restore',[...marked])}>
      {working?'正在保存…':(active?'排除已勾选':'恢复已勾选')+'（'+marked.size+'）'}</button>
      {pages>1 && <div><button disabled={working || !currentPage} onClick={()=>setPage(currentPage-1)}>上一页</button>
        <span>{currentPage+1} / {pages}</span><button disabled={working || currentPage+1>=pages} onClick={()=>setPage(currentPage+1)}>下一页</button></div>}</footer>
  </dialog>;
}
