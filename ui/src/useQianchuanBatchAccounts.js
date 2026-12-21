import {bridgeError} from './QianchuanDiagnostic';
import {useCallback,useEffect,useMemo,useRef,useState} from 'react';
import {rosterSetKey} from './qianchuanRoster';

const idle={state:'idle',rows:[],retry_product_ids:[],processed:0,total:0};

export function useQianchuanRosterCache(call,enabled,owner,products,handles,completedJob) {
  const ids=rosterSetKey(products.map(p=>p.id)),actors=rosterSetKey(handles);
  const scope=JSON.stringify([owner,ids,actors]);
  const [saved,setSaved]=useState(null),[revision,setRevision]=useState(0);
  const request=useMemo(()=>({scope}),[scope,enabled,completedJob,revision]);
  useEffect(()=>{
    if(!enabled || !owner || ids==='[]')return;
    let current=true;
    const pids=JSON.parse(ids),accountIds=JSON.parse(actors);
    const read=async()=>{
      const reply=await call('qianchuan_batch_accounts','cached',{advertiser_id:owner,products:pids.map(id=>({id})),account_ids:accountIds});
      if(!reply?.ok)throw bridgeError(reply,'未能读取本机的选号记录。');
      const data=reply.data,rows=data?.rows;
      if(data?.state!=='cached' || data.advertiser_id!==owner || !Array.isArray(data.account_ids) ||
        data.account_ids.length!==accountIds.length || rosterSetKey(data.account_ids)!==actors || !Array.isArray(rows) || rows.length!==pids.length ||
        rosterSetKey(rows.map(r=>r?.product_id))!==ids || rows.some(r=>!r ||
          (r.account_id && r.account_id!==owner) ||
          (r.cache_source && (r.account_id!==owner || !['local','legacy','attempt'].includes(r.cache_source))) ||
          (!r.cache_source && r.status!=='pending')))throw Error('本机返回的选号记录与当前投放户或商品范围不一致。');
      if(current)setSaved({request,rows:rows.filter(r=>r.cache_source),error:''});
    };
    read().catch(err=>{if(current)setSaved(previous=>({request,rows:previous?.request.scope===scope?previous.rows:[],error:err.message}));});
    return ()=>{current=false;};
  },[call,enabled,owner,ids,actors,scope,request]);
  return {loaded:saved?.request===request && !saved.error,rows:saved?.request.scope===scope?saved.rows:[],
    needsOwner:!owner,error:saved?.request===request?saved.error:'',retry:()=>setRevision(n=>n+1)};
}

export default function useQianchuanBatchAccounts(call,ready) {
  const [job,setJob]=useState(idle),[message,setMessage]=useState(''),[working,setWorking]=useState(false);
  const [diagnostic,setDiagnostic]=useState(null);
  const [errorOwner,setErrorOwner]=useState('');
  const [loaded,setLoaded]=useState(false);
  const version=useRef(0),sending=useRef(false),mounted=useRef(true);
  const read=useCallback(async(action,payload)=>{
    const reply=await call('qianchuan_batch_accounts',action,payload);
    if(!reply?.ok)throw bridgeError(reply,'暂时无法读取任务进度。');
    const state=reply.data;
    if(state?.state==='idle')return idle;
    if(!state?.job_id || !Array.isArray(state.rows) || !['running','complete','cancelled'].includes(state.state))
      throw Error('未取得完整的读取任务信息。');
    return state;
  },[call]);

  useEffect(()=>{mounted.current=true;return ()=>{mounted.current=false;};},[]);
  useEffect(()=>{
    if(!ready)return;
    const stamp=version.current;
    let current=true;
    read('status',{}).then(state=>{if(current && stamp===version.current)setJob(state);}).catch(()=>{})
      .finally(()=>{if(current)setLoaded(true);});
    return ()=>{current=false;};
  },[ready,read]);

  useEffect(()=>{
    if(!ready || working || job.state!=='running')return;
    let current=true,timer;
    const poll=async()=>{
      const stamp=version.current;
      try{
        const state=await read('status',{job_id:job.job_id});
        if(!current || stamp!==version.current)return;
        if(state.job_id!==job.job_id)throw Error('任务编号已变化，请刷新进度。');
        setJob(state);setMessage('');
        if(state.state!=='running')return;
      }catch(err){if(current && stamp===version.current){setErrorOwner(job.advertiser_id);setMessage(err.message);}}
      if(current)timer=setTimeout(poll,1200);
    };
    timer=setTimeout(poll,700);
    return ()=>{current=false;clearTimeout(timer);};
  },[ready,working,job.job_id,job.state,read]);

  async function act(action,payload) {
    if(sending.current || !ready)return;
    sending.current=true;setWorking(true);setMessage('');setDiagnostic(null);setErrorOwner(payload.advertiser_id || job.advertiser_id || '');
    version.current++;
    try{
      const state=await read(action,payload);
      if(mounted.current){setJob(state);return state;}
    }catch(err){if(mounted.current){setMessage(err.message);setDiagnostic(err.diagnostic || null);}}
    finally{sending.current=false;if(mounted.current)setWorking(false);}
  }
  return {job,loaded,working,message,diagnostic,errorOwner,act};
}
