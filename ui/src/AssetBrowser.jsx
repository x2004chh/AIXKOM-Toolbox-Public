import Feedback from './Feedback.jsx';
import {useFeedback, ERROR_MS} from './useFeedback.js';
import React,{useEffect,useRef,useState} from 'react';
import {Copy, FolderOpen, ImageOff, LoaderCircle, Images, Maximize2, X} from 'lucide-react';
import {invoke, isTauri} from '@tauri-apps/api/core';
import {commandError} from './bridge/runtime.js';

function AssetPreview({item, onClose}) {
 const dialog = useRef(null);
 const [url, setUrl] = useState('');
 const [error, setError] = useState('');
 useEffect(() => {
  let active = true;
  dialog.current.showModal();
  invoke('plugin:aixkom-assets|asset_preview', {id: String(item.id)}).then(value => {
   if (active) setUrl(value);
  }, reason => {
   if (active) setError(commandError(reason).message);
  });
  return () => { active = false; };
 }, [item.id]);
 return <dialog ref={dialog} onClose={onClose} aria-label={item.name + ' 原图预览'}
  style={{maxWidth:'90vw',maxHeight:'92vh',padding:16,border:0,borderRadius:12}}>
  <header style={{display:'flex',alignItems:'center',justifyContent:'space-between',gap:16}}>
   <strong>{item.name}</strong>
   <button type="button" className="icon-button" aria-label="关闭原图预览" onClick={() => dialog.current.close()}><X size={18}/></button>
  </header>
  {error ? <p role="alert">{error}</p> : url
   ? <img src={url} alt={item.name + ' 原图'} style={{display:'block',maxWidth:'84vw',maxHeight:'78vh',objectFit:'contain'}}
       onError={() => setError('无法加载原图预览。')}/>
   : <p role="status">正在读取原图…</p>}
 </dialog>;
}

function AssetActions({item, onPreview, onStatus}) {
 const run = async (command, message) => {
  try {
   await invoke('plugin:aixkom-assets|' + command, {id: String(item.id)});
   onStatus({id: item.id, message});
  } catch (reason) {
   onStatus({id: item.id, message: commandError(reason).message}, ERROR_MS);
  }
 };
 return <div aria-label={item.name + ' 素材操作'} style={{display:'flex',alignItems:'center',gap:2}}>
  <button type="button" className="icon-button" title="预览原图" aria-label={'预览原图 ' + item.name}
   onClick={() => onPreview(item)}><Maximize2 size={15}/></button>
  <button type="button" className="icon-button" title="复制路径" aria-label={'复制路径 ' + item.name}
   onClick={() => run('copy_asset_path', '已复制素材路径。')}><Copy size={15}/></button>
  <button type="button" className="icon-button" title="打开所在文件夹" aria-label={'打开所在文件夹 ' + item.name}
   onClick={() => run('reveal_asset', '已打开素材文件夹。')}><FolderOpen size={15}/></button>
 </div>;
}


const fmt=v=>Number(v)>=1024?(Number(v)/1024).toFixed(2)+' MB':Math.round(Number(v))+' KB';
export default function AssetBrowser({items,activeId,checked,onToggle,onOpen,load,size}) {
 const host=useRef(null),loader=useRef(load),pending=useRef(new Set()),cache=useRef({}),queue=useRef(new Set()),timer=useRef(null),alive=useRef(true);
 const [thumbs,setThumbs]=useState({});
 const [preview,setPreview]=useState(null);
 const [assetStatus,setAssetStatus,dismissAsset]=useFeedback(null, undefined, '素材库');
 const native = isTauri();
 const visiblePreview = preview && items.some(item => item.id === preview.id);
 const closePreview = () => setPreview(null);
 loader.current=load;
 useEffect(()=>{alive.current=true;return()=>{alive.current=false;clearTimeout(timer.current)}},[]);
 useEffect(()=>{
  const drain=async()=>{
   timer.current=null;
   const ids=[...queue.current].filter(id=>!pending.current.has(id)&&!cache.current[id]).slice(0,12);
   ids.forEach(id=>{pending.current.add(id);queue.current.delete(id)});
   if(!ids.length)return;
   let received={};
   try{const r=await loader.current(ids,256);for(const id of ids)received[id]={url:r?.thumbnails?.[id],error:r?.errors?.[id]||(!r?.thumbnails?.[id]?'无法读取缩略图':'')}}catch(e){for(const id of ids)received[id]={error:e.message}}
   ids.forEach(id=>pending.current.delete(id));
   Object.assign(cache.current,received);
   if(alive.current)setThumbs({...cache.current});
   if(queue.current.size&&alive.current)timer.current=setTimeout(drain,30);
  };
  const observer=new IntersectionObserver(entries=>{entries.forEach(e=>{const id=e.target.dataset.id;if(e.isIntersecting){if(!cache.current[id]&&!pending.current.has(id))queue.current.add(id)}else queue.current.delete(id)});if(queue.current.size&&!timer.current)timer.current=setTimeout(drain,40)},{root:host.current,rootMargin:'180px'});
  host.current.querySelectorAll('[data-id]').forEach(el=>observer.observe(el));
  return()=>{observer.disconnect();queue.current.clear();clearTimeout(timer.current);timer.current=null};
 },[items]);
 return <div ref={host} className={'asset-list photo-list '+size}>{!items.length?<div className="asset-empty"><Images size={30}/><strong>拖入图片或文件夹</strong><span>也可点击上方按钮添加</span></div>:items.map(item=>{const id=String(item.id),t=thumbs[id];return <div data-id={id} className={'asset-row photo-row '+(activeId===id?'active':'')} key={id}>
  <input type="checkbox" aria-label={'选择 '+item.name} checked={checked.has(id)} onChange={()=>onToggle(id)}/>
  <button className="asset-open" onClick={()=>onOpen(id,t?.url)} title={item.path}><span className="actual-thumbnail">{t?.url?<img src={t.url} alt={item.name+' 缩略图'} loading="lazy"/>:t?.error||item.error?<span title={t?.error||item.error}><ImageOff size={23}/><small>读取失败</small></span>:<LoaderCircle className="spin" size={20}/>}</span><span className="asset-details"><strong>{item.name}</strong>{item.editor_copy&&<small>{item.grade_copy?'调色版':'修图版'}</small>}<small>{item.width||'—'} × {item.height||'—'} · {fmt(item.size_kb)}</small><em className={item.category?'category-tag':''}>{item.category||'未分类'}</em>{(item.import_folder||item.relative_dir)&&<small className="asset-origin" title={item.import_root||item.relative_dir}>{[item.import_folder,item.relative_dir].filter(Boolean).join(' / ')}</small>}</span></button>
  {native && <AssetActions item={item} onPreview={setPreview} onStatus={setAssetStatus}/>}
  {assetStatus?.id === item.id && <span role="status" className="asset-origin"><Feedback dismiss={dismissAsset}>{assetStatus.message}</Feedback></span>}
 </div>})}{visiblePreview && <AssetPreview key={preview.id} item={preview} onClose={closePreview}/>}</div>
}
