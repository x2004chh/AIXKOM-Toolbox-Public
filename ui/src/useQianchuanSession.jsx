import React,{useCallback,useEffect,useRef,useState} from 'react';
import {CheckCircle2,ExternalLink,LogIn,RefreshCw} from 'lucide-react';
import {bridgeError} from './QianchuanDiagnostic';
import {sessionKey,sessionName,sessionProfileBusy,sessionStatus} from './qianchuanSessionStatus';

export default function useQianchuanSession(active,ready,call) {
  const [session,setSession]=useState(null),[working,setWorking]=useState(null);
  const [readError,setReadError]=useState('');
  const [issues,setIssues]=useState({}),[confirmations,setConfirmations]=useState({});
  const [scopeRevision,setScopeRevision]=useState(0);
  const sequence=useRef(0),accepted=useRef(0),epoch=useRef(0),lock=useRef(false),focusLock=useRef(false),mounted=useRef(true);
  const lastResume=useRef(0);
  const refresh=useCallback(async(kind='qianchuan',action='status')=>{
    const stamp=++sequence.current,started=epoch.current;
    let reply,lockIssue;
    try{
      reply=await call('qianchuan_background_session',action,{kind});
      lockIssue=sessionProfileBusy(reply?.diagnostic)?reply.diagnostic:null;
      if(action==='resume' && (!reply?.ok || reply.data?.kind!=='dedicated'))
        reply=await call('qianchuan_background_session','status',{kind});
    }catch{reply={ok:false,error:'暂时无法读取本机登录状态。'};}
    if(!mounted.current || started!==epoch.current || stamp<accepted.current)return;
    if(reply?.ok && reply.data?.kind==='dedicated'){
      const key=sessionKey(kind),data=reply.data;
      accepted.current=stamp;setSession(lockIssue?{...data,verification:{...data.verification,
        [key]:{...data.verification?.[key],code:'session_busy',profile_busy:true,message:lockIssue.reason}}}:data);setReadError('');
    } else {
      accepted.current=stamp;
      const key=sessionKey(kind),message=reply?.error || '暂时无法读取本机登录状态。';
      setReadError(message);
      setSession(previous=>previous?{...previous,ready:{...previous.ready,[key]:false},verification:{...previous.verification,
        [key]:{code:lockIssue?'session_busy':'status_unavailable',profile_busy:!!lockIssue,message}}}:null);
    }
  },[call]);
  useEffect(()=>{mounted.current=true;return ()=>{mounted.current=false;};},[]);
  const watching=!!working || session?.login_open || Object.values(session?.verification || {}).some(v=>v?.pending);
  const profileBusy=Object.values(session?.verification || {}).some(sessionProfileBusy);
  useEffect(()=>{
    if(!active || !ready)return;
    const sync=()=>{
      const interval=profileBusy?5000:60000;
      const resume=Date.now()-lastResume.current>=interval;
      if(resume)lastResume.current=Date.now();
      refresh('qianchuan',resume?'resume':'status').catch(()=>{if(mounted.current)setReadError('暂时无法读取本机登录状态。');});
    };
    sync();
    const timer=setInterval(sync,watching?1200:profileBusy?5000:10000);
    window.addEventListener('focus',sync);
    return ()=>{clearInterval(timer);window.removeEventListener('focus',sync);};
  },[active,ready,refresh,watching,profileBusy]);
  async function manage(kind,action) {
    if(lock.current || !ready)return;
    const key=sessionKey(kind);
    lock.current=true;epoch.current++;setWorking({key,action});
    setIssues(prev=>({...prev,[key]:null}));
    try {
      const reply=await call('qianchuan_background_session',action,{kind});
      if(!reply?.ok || reply.data?.kind!=='dedicated')throw bridgeError(reply,'暂时无法确认'+sessionName(kind)+'会话状态。');
      if(!mounted.current)return;
      setSession(reply.data);
      if(action==='finish' && sessionStatus(reply.data,kind).ready)setConfirmations(prev=>({...prev,[key]:(prev[key] || 0)+1}));
      if(kind==='qianchuan' && action==='login')setScopeRevision(v=>v+1);
    } catch(err) {
      const before=sessionStatus(session,kind);
      if(mounted.current)setIssues(prev=>({...prev,[key]:{...err.diagnostic,message:err?.message || String(err),wasReady:before.ready,verifiedAt:before.verifiedAt}}));
    } finally {
      epoch.current++;lock.current=false;
      if(mounted.current){setWorking(null);refresh(kind).catch(()=>{});}
    }
  }
  async function view(kind) {
    if(focusLock.current || !ready)return;
    focusLock.current=true;
    const key=sessionKey(kind),started=epoch.current;
    try {
      const reply=await call('qianchuan_background_session','view',{kind});
      if(!reply?.ok)throw bridgeError(reply,'未能展示'+sessionName(kind)+'窗口。');
      if(mounted.current && epoch.current===started && reply.data?.kind==='dedicated'){epoch.current++;setSession(reply.data);}
    } catch(err) {
      const current=sessionStatus(session,kind);
      if(mounted.current)setIssues(prev=>({...prev,[key]:{...err.diagnostic,message:err?.message || String(err),wasReady:current.ready,verifiedAt:current.verifiedAt}}));
    } finally {focusLock.current=false;}
  }
  function control(kind,busy,primary=false,recovering=false) {
    if(!session)return <div className="qc-session" role="status"><span>{readError || '正在读取本机登录状态…'}</span>
      {readError && <button disabled={!ready || busy} onClick={()=>refresh(kind,'resume').catch(()=>{})}>重试连接</button>}</div>;
    const state=sessionStatus(session,kind),{key,opened,configured,expired,pending}=state;
    const prior=issues[key];
    const issue=prior && !(state.ready && (!prior.wasReady || state.verifiedAt>prior.verifiedAt))?prior.message:'';
    const name=sessionName(kind);
    const disabled=!ready || busy || !!working;
    const checking=working?.key===key && working.action==='finish';
    const inspecting=opened || pending || checking || (!state.ready && !expired && (configured || !!issue || (state.code && state.code!=='login_required')));
    const otherOpen=session?.login_open && !opened;
    const currentMessage=working?.key===key && working.action==='finish'?'正在检查'+name+'会话…':
      (!state.ready && state.code && state.message) || issue || (!state.ready && state.message);
    const viewButton=()=><button disabled={!ready || busy || (!!working && !checking)} onClick={()=>view(kind)}><ExternalLink size={14}/>查看{name}窗口</button>;
    const verify=()=><button className={primary?'qc-primary':''} disabled={disabled || otherOpen || pending} onClick={()=>manage(kind,'finish')}>
      <RefreshCw size={14}/>{opened?'登录完成，转入后台':'重新核对'+name+'状态'}</button>;
    if(state.profileBusy || (issue && !state.ready && sessionProfileBusy(prior)))return <div className="qc-session qc-busy-session" aria-label={name+'会话'}>
      <strong>{name}的登录窗口由另一份工具箱使用</strong>
      <small>可切回原工具箱继续。要在这里处理，可保存并退出原工具箱，登录窗口释放后会自动恢复。</small>
      <button disabled={disabled || pending} onClick={()=>manage(kind,'finish')}><RefreshCw size={14}/>重新核对{name}状态</button></div>;
    return <div className="qc-session" aria-label={name+'会话'}>
      {state.ready && !checking?<><span><CheckCircle2 size={13}/>{name}已就绪</span>
        {recovering?<>{verify()}{viewButton()}</>:<button disabled={disabled} onClick={()=>manage(kind,'login')}>更换登录</button>}</> :
      pending && !opened && !checking?<span role="status">正在后台恢复{name}登录…</span>:
      inspecting?<><span>{pending || checking?'正在核对':opened?'窗口已打开':'页面待核对'} · {name}</span>{verify()}{viewButton()}</> :
      <>{expired && <span>{name}登录已过期</span>}
        <button className={primary?'qc-primary':''} disabled={disabled} onClick={()=>manage(kind,'login')}>
          <LogIn size={14}/>{expired?'重新登录'+name:'登录'+name}</button>
        {session && !expired && <button disabled={disabled || otherOpen} onClick={()=>manage(kind,'finish')}>检查已有登录</button>}</>}
      {currentMessage && <small>{currentMessage}</small>}
    </div>;
  }
  return {control,refresh,session,loading:!session && !readError,manage,working,confirmations,scope:[session?.account_id || '',scopeRevision].join('|')};
}
