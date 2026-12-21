import React,{useState} from 'react';
import {appendLookupAccounts} from './qianchuanLookupAccounts';

export default function QianchuanLookupAccountEditor({accounts,saving,disabled,onCancel,onSave}){
  const [removed,setRemoved]=useState([]),[text,setText]=useState(''),[error,setError]=useState('');
  const remaining=accounts.filter(a=>!removed.includes(a.id));
  async function submit(event){
    event.preventDefault();
    if(disabled || saving || (!removed.length && !text.trim()))return;
    try{setError('');const list=appendLookupAccounts(remaining,text);await onSave(list);}
    catch(err){setError(err.message);}
  }
  return <form className="qc-account-editor" aria-label="管理抖音号" onSubmit={submit}>
    {remaining.length>0 && <ul aria-label="本机账号列表">{remaining.map(a=><li key={a.id}>
      <span>{a.name}{a.name!==a.id && <small> @{a.id}</small>}</span>
      <button className="qc-link" type="button" aria-label={'移除 '+a.id} disabled={disabled || saving}
        onClick={()=>{setError('');setRemoved(ids=>[...ids,a.id]);}}>移除</button></li>)}</ul>}
    <label>新增抖音号<textarea rows={3} value={text} disabled={disabled || saving} autoCapitalize="none" spellCheck={false}
      placeholder={'每行一个抖音号，空格后可填写名称'} onChange={e=>{setText(e.target.value);setError('');}}/></label>
    <p className="qc-help">填写主页上的公开抖音号，名称选填。商品可投资格会在读取时核实。</p>
    {error && <p className="qc-alert error" role="alert">{error}</p>}
    <div className="qc-controls"><button className="qc-primary" type="submit" disabled={disabled || saving || (!text.trim() && !removed.length)}>
      {saving?'正在保存…':'保存账号列表'}</button><button type="button" disabled={saving} onClick={onCancel}>取消</button></div>
  </form>;
}
