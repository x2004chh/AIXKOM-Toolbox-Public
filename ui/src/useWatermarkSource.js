import {useEffect, useRef, useState} from 'react';

// Only these settings change the pixels of the unplaced watermark.
// Moving a handle or selecting another product uses the already prepared logo.
export function watermarkSourceKey(config) {
  return JSON.stringify(config.kind==='文字水印' ?
    {kind:config.kind,text:config.text,color:config.color} :
    {kind:config.kind,watermark_id:config.watermark_id,image_path:config.image_path,
      color:config.color,trim:config.trim,remove_white:config.remove_white});
}

export default function useWatermarkSource(active, call, config) {
  const key=watermarkSourceKey(config);
  const recent=useRef(new Map());
  const [record,setRecord]=useState(null);
  const [retry,setRetry]=useState(0);
  useEffect(()=>{
    if(!active || recent.current.has(key)) return;
    let live=true;
    const timer=setTimeout(async()=>{
      try {
        const source=await call('watermark_preview_source',JSON.parse(key));
        if(!live)return;
        if(!source?.source_url || !(source.source_aspect>0)) throw Error('未能载入水印素材。');
        recent.current.set(key,source);
        if(recent.current.size>4) recent.current.delete(recent.current.keys().next().value);
        setRecord({key,source});
      } catch(error) {
        if(live)setRecord({key,error:error.message||'未能载入水印素材。'});
      }
    },100);
    return ()=>{live=false;clearTimeout(timer)};
  },[active,call,key,retry]);
  const source=recent.current.get(key)||((record?.key===key)&&record.source);
  return {source,error:record?.key===key && !source ? record.error : null,
    retry:()=>{setRecord(null);setRetry(value=>value+1)}};
}
