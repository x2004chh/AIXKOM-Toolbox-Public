import {useEffect,useRef,useState} from 'react';
import {bridgeError,checkedReply,staleReply} from './qianchuanReply.js';

export function productCodeStyles(action,reply) {
  const fallback='货号读取未完成，可重试同步。';
  if(action==='refresh_codes' && checkedReply(reply,fallback)===staleReply)return staleReply;
  if(!reply?.ok || !reply.data?.styles)throw bridgeError(reply,fallback);
  return reply.data.styles;
}

export default function useQianchuanProductCodes({rows,catalog,owner,active,localReady,shopReady,reading,call}) {
  const originals=new Map(catalog.map(p=>[p.id,p]));
  for(const row of rows)if(!originals.has(row.id) || row.product_code || row.product_code_issue)originals.set(row.id,row);
  const key=JSON.stringify([owner,[...originals.keys()].sort(),rows.map(p=>p.id)]);
  const latest=useRef(key),attempt=useRef(''),generation=useRef(0);
  latest.current=key;
  const [state,setState]=useState(null),[refresh,setRefresh]=useState(0);
  const forced=useRef(null),inFlight=useRef(null);
  async function fetchCodes(action,payload) {
    const reply=await call('qianchuan_lookup_settings',action,{owner,...payload});
    return productCodeStyles(action,reply);
  }
  useEffect(()=>{
    if(!active || !localReady || !rows.length)return;
    let live=true;
    const product_ids=[...originals.keys()];
    async function load(){
      let styles={};
      try {
        styles=await fetchCodes('codes',{product_ids});
        if(!live)return;
        setState({key,styles});
        const checkTime=Date.now()/1000-86400;
        const needRead=rows.some(p=>{
          const s=styles[p.id];
          return s?!s.correction && !s.code && s.checked_at<checkTime:!originals.get(p.id)?.product_code;
        });
        let sync=inFlight.current?.key===key?inFlight.current:null;
        if(!sync){
          const force=forced.current===key;
          if(!shopReady || reading || !(force || needRead && attempt.current!==key))return;
          forced.current=null;attempt.current=key;
          sync={key,promise:fetchCodes('refresh_codes',{product_ids})};
          inFlight.current=sync;
        }
        setState({key,styles,loading:true});
        try{
          const updated=await sync.promise;
          if(updated===staleReply){
            if(inFlight.current===sync)attempt.current='';
          }else styles=updated;
        }
        finally{if(inFlight.current===sync)inFlight.current=null;}
        if(live)setState({key,styles});
      }catch(err){if(live)setState({key,styles,error:err.message});}
    }
    load();
    return ()=>{live=false;};
  },[key,active,localReady,shopReady,reading,refresh,call]);
  const current=state?.key===key?state:null;
  function get(id){
    const s=current?.styles?.[id], p=originals.get(id);
    return {code:s?s.correction || s.code:p?.product_code || '',issue:s?(s.correction?'':s.issue):p?.product_code_issue || '',
      corrected:!!s?.correction,checked:!!s?.checked_at};
  }
  async function save(changes){
    const stamp=++generation.current;
    const styles=await fetchCodes('correct_codes',{changes});
    if(latest.current===key && generation.current===stamp)
      setState(prev=>({...prev,key,styles:{...(prev?.key===key?prev.styles:{}),...styles}}));
  }
  return {get,save,settled:!!current && !current.loading,loading:!current || !!current.loading,error:current?.error,
    canRefresh:localReady && shopReady && !reading && !current?.loading,
    sync(){forced.current=key;setRefresh(n=>n+1);}};
}
