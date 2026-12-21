import React,{useEffect,useState} from 'react';
import {importSelection,toggleImport,importDecision,importLabel} from './upgradeImport.js';
export default function UpgradeImport({call,ready,onApplied}) {
  const [open,setOpen]=useState(false),[state,setState]=useState({}),[categories,setCategories]=useState([]);
  const [category,setCategory]=useState('qianchuan'),[items,setItems]=useState([]),[selected,setSelected]=useState(new Set());
  const [busy,setBusy]=useState(''),[error,setError]=useState('');
  const refresh=async()=>{const rows=await call('upgrade_import_list',category);setItems(rows);setSelected(importSelection(rows));};
  const action=async(label,fn)=>{setBusy(label);setError('');try{await fn();}catch(e){setError(e.message||String(e));}finally{setBusy('');}};
  useEffect(()=>{
    if(!ready)return;
    const reopen=()=>action('正在读取导入状态',async()=>{
      setItems([]);setSelected(new Set());
      try{setState(await call('upgrade_import_reopen'));setOpen(true);}
      catch(e){setState({phase:'unavailable'});setOpen(true);throw e;}
    });
    window.addEventListener('aixkom-upgrade-import',reopen);
    return()=>window.removeEventListener('aixkom-upgrade-import',reopen);
  },[ready,call]);
  useEffect(()=>{if(open&&state.phase!=='unavailable')action('正在读取可导入项',async()=>{setCategories(await call('upgrade_import_categories'));await refresh();});},[open,category]);
  if(!open)return null;
  if(state.phase==='unavailable')return <div className="modal-backdrop"><section className="result-dialog" role="dialog" aria-modal="true" aria-label="从 1.11 导入">
    <p role="alert">{error||'暂时无法读取旧版数据。'}</p><button onClick={()=>setOpen(false)}>关闭</button>
  </section></div>;
  return <div className="modal-backdrop"><section className="result-dialog" role="dialog" aria-modal="true" aria-label="从 1.11 导入">
    <h2>从 1.11 导入数据</h2><p>请先关闭 1.11。历史记录导入后，只有勾选确认的内容才会生效。</p>
    <p role="status">{busy||({waiting_close:'1.11 仍在运行，请关闭后重试',pending:'请选择要应用的内容',completed:'已完成',failed:'上次导入未完成，可安全重试'}[state.phase]||'等待导入')}</p>
    {error&&<p role="alert">{error}</p>}
    <button disabled={!!busy} onClick={()=>action('正在复制、脱敏并导入历史记录',async()=>{setState(await call('upgrade_import_prepare'));await refresh();})}>检测关闭并导入历史记录</button>
    <label>导入类别<select value={category} disabled={!!busy} onChange={e=>setCategory(e.target.value)}>{categories.map(c=><option key={c.id} value={c.id} disabled={!c.available}>{c.name}{c.available||c.not_required?'':'（后续接入）'}</option>)}</select></label>
    <div style={{maxHeight:'40vh',overflow:'auto'}}>{items.map(i=><label key={i.id} style={{display:'block',margin:'12px 0'}}><input type="checkbox" checked={selected.has(i.id)} disabled={!!busy||!i.applicable||i.applied} onChange={()=>setSelected(toggleImport(items,selected,i.id))}/>{importLabel(i)}{i.conflict?'（与当前数据冲突，勾选后覆盖）':''}{i.applied?'（已应用）':''}{!i.applicable?'（不适用）':''}{i.reason&&`（${i.reason}）`}{i.dependencies?.length>0?'（将一并勾选依赖素材；取消素材会取消此预设）':''}</label>)}</div>
    <div className="dialog-actions"><button disabled={!!busy} onClick={()=>action('正在保存',async()=>{await importDecision(call,'defer');setOpen(false);})}>稍后再说</button><button disabled={!!busy} onClick={()=>action('正在保存',async()=>{await importDecision(call,'decline');setOpen(false);})}>不导入</button><button disabled={!!busy||!items.length} onClick={()=>action('正在应用所选内容',async()=>{const result=await call('upgrade_import_apply',category,[...selected]);setState(result);await onApplied?.();await refresh();if(category==='qianchuan'||result.phase==='completed')setOpen(false);})}>确认所选内容</button></div>
  </section></div>;
}
