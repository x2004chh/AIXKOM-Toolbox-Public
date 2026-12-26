import Feedback from './Feedback.jsx';
import {useFeedback, ERROR_MS} from './useFeedback.js';
import {bridgeError} from './QianchuanDiagnostic';
import React,{useEffect,useState} from 'react';
import useQianchuanProductCodes from './useQianchuanProductCodes';

export function usePlanNames(rows,catalog,options) {
  const {localReady,call,active}=options;
  const codes=useQianchuanProductCodes({...options,rows,catalog});
  const [date,setDate]=useState(''),[response,setResponse]=useState(null);
  const [template,setTemplate]=useState('{货号} {日期}');
  const [fallback,setFallback]=useState('product_id');
  const toProduct=p=>{const {code,issue}=codes.get(p.id);return {id:p.id,product_code:code,...(issue?{product_code_issue:issue}:{})};};
  const products=rows.map(toProduct);
  const catalogProducts=catalog.map(toProduct).filter(p=>p.product_code && !p.product_code_issue);
  const request={products,template,missing_code:fallback,...(catalogProducts.length?{catalog_products:catalogProducts}:{})};
  const signature=JSON.stringify({...request,...(date?{naming_date:date}:{})});
  useEffect(()=>{
    if(!active || !localReady || !products.length)return;
    let current=true;
    const timer=setTimeout(async()=>{
      try{
        const request=JSON.parse(signature);
        const reply=await call('qianchuan_workbench_batch','names',request);
        if(!reply?.ok)throw bridgeError(reply,'无法生成计划名称。');
        const result=reply.data;
        if(!Array.isArray(result?.rows) || result.rows.length!==request.products.length || !/^\d{4}-\d{2}-\d{2}$/.test(result.naming_date))
          throw Error('计划名称预览不完整。');
        const returned=new Set(result.rows.map(r=>r.product_id));
        if(request.products.some(p=>!returned.has(p.id)))throw Error('计划名称与所选商品不一致。');
        if(current)setResponse({signature,...result});
      }catch(err){if(current)setResponse({signature,error:err.message,rows:[]});}
    },150);
    return ()=>{current=false;clearTimeout(timer);};
  },[active,localReady,call,signature]);
  const preview=response?.signature===signature?response:null;
  const byId=new Map((preview?.rows || []).map(p=>[p.product_id,p]));
  const naming=preview?.naming_date?{...request,naming_date:preview.naming_date}:null;
  return {products,byId,naming,date,setDate,template,setTemplate,codes,fallback,setFallback,hasCatalog:catalogProducts.length>0,error:preview?.error};
}

export function QianchuanNames({names,rows,planLines}) {
  const [paste,setPaste]=useState(''),[message,setMessage,dismissMessage]=useFeedback('', undefined, '千川乘方');
  const [editing,setEditing]=useState(''),[value,setValue]=useState(''),[saving,setSaving]=useState(false);
  async function save(entries) {
    setSaving(true);setMessage('');
    try{await names.codes.save(entries);setEditing('');setPaste('');setMessage('货号已保存，下次按商品 ID 自动带入。');}
    catch(err){setMessage(err.message, ERROR_MS);}
    finally{setSaving(false);}
  }
  function apply(){
    const ids=new Set(rows.map(p=>p.id)),changes=new Map();
    for(const [i,line] of paste.split(/\r?\n/).entries()){
      if(!line.trim())continue;
      const match=line.trim().match(/^([1-9]\d{5,19})[\t ,，]+(.+)$/),code=match?.[2].trim();
      if(!match || !code || !ids.has(match[1]) || (changes.has(match[1]) && changes.get(match[1])!==code)){
        setMessage('第 '+(i+1)+' 行需要本批商品的完整 ID 及唯一货号。',ERROR_MS);return;
      }
      changes.set(match[1],code);
    }
    if(!changes.size)return;
    save(Object.fromEntries(changes));
  }
  const found=names.products.filter(p=>p.product_code && !p.product_code_issue).length;
  return <div className="qc-draft-choice"><div className="qc-row"><strong>货号与计划名称</strong>
    <button disabled={saving || !names.codes.canRefresh} onClick={()=>names.codes.sync()}>从抖店更新货号</button></div>
    <p className="qc-help qc-summary" role="status">{names.codes.loading?'正在后台读取抖店在售货号…':'本批 '+rows.length+' 款，已匹配 '+found+' 款货号。'}</p>
    {names.codes.error && <p role="alert" className="qc-alert">{names.codes.error}</p>}<div className="qc-controls">
    <label>命名格式<input value={names.template} onChange={e=>names.setTemplate(e.target.value)} aria-describedby="qc-template-fields"/></label>
    <label>命名日期<input type="date" aria-label="命名日期" value={names.date || names.naming?.naming_date || ''} onChange={e=>names.setDate(e.target.value)}/></label>
    <label>缺货号时<select value={names.fallback} onChange={e=>names.setFallback(e.target.value)}><option value="product_id">用商品 ID 和日期命名</option><option value="skip">跳过该款</option></select></label></div>
    <p className="qc-help qc-summary" id="qc-template-fields">保留「{'{货号}'}」，可选「{'{日期}'}」「{'{商品ID}'}」，顺序和前后缀可自定义。例如「夏装-{'{日期}'}-{'{货号}'}」。</p>
    <p className="qc-help qc-summary">日期按北京时间计算。{names.hasCatalog?'同货号的不同链接按在售清单中的商品 ID 排为 1号、2号。':'同货号的不同链接按本批商品编号。'}</p>
    <div className="qc-scroll qc-roster-table"><table><thead><tr><th>商品</th><th>货号</th><th>计划名称预览</th></tr></thead><tbody>
      {rows.map((row,i)=>{const result=names.byId.get(row.id);return <tr key={row.id}><td>{row.name || row.id}<small>{row.id}</small></td>
        <td>{editing===row.id?<div className="qc-controls"><input aria-label={'货号 '+row.id} value={value} onChange={e=>setValue(e.target.value)}/>
          <button disabled={saving || !value.trim()} onClick={()=>save({[row.id]:value})}>保存</button><button onClick={()=>setEditing('')}>取消</button>
          {names.codes.get(row.id).corrected && <button disabled={saving} onClick={()=>save({[row.id]:''})}>恢复自动货号</button>}</div>:<>
          <span>{names.products[i].product_code || (names.products[i].product_code_issue?'货号有冲突':names.codes.get(row.id).checked?'抖店未标货号':'尚未取得')}</span>{' '}
          <button className="qc-link" aria-label={'校正货号 '+row.id} disabled={names.codes.loading || saving} onClick={()=>{setValue(names.products[i].product_code);setEditing(row.id);}}>校正</button></>}</td>
        <td>{planLines && result?.status==='ready'?planLines.filter(l=>l.row.id===row.id).map(l=><div key={l.key}>{l.name}{l.name.length>50 && <small>超过 50 个字符</small>}</div>):
          result?.plan_name || result?.reason || (names.error?'名称待核对':'生成中…')}</td></tr>;})}
    </tbody></table></div>{names.error && <p role="alert" className="qc-alert">{names.error}</p>}
    <details className="qc-simple"><summary>批量校正货号</summary><label>每行粘贴商品 ID 和货号，用制表符、空格或逗号分隔
      <textarea rows={3} value={paste} onChange={e=>{setPaste(e.target.value);setMessage('');}}/></label>
      <button disabled={!paste.trim() || saving || names.codes.loading} onClick={apply}>保存这批货号</button></details>{message && <p role="status"><Feedback dismiss={dismissMessage}>{message}</Feedback></p>}
  </div>;
}
