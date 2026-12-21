import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {includedProducts} from './qianchuanCatalog';

const empty = {catalog:null, authors:null, product_ids:[], other_lists:[], excluded_products:[]};

export default function useQianchuanLookupLibrary(owner, ready, call) {
  const [saved,setSaved]=useState(null),[error,setError]=useState('');
  const [revision,setRevision]=useState(0);
  const [campaignWrites,setCampaignWrites]=useState({});
  const campaignPending=useRef(new Map());
  const campaignTicks=useRef(new Map());
  const scopeKey=useMemo(()=>({owner}),[owner]);
  const queue=useRef(Promise.resolve()), current=useRef(scopeKey);
  current.current=scopeKey;
  // Keep writes ordered even across a quick A → B → A switch.
  const request=useCallback((scope,action,data={},service='qianchuan_lookup_settings')=>{
    function send() {
      const task=queue.current.then(async()=>{
        const reply=await call(service,action,{owner:scope,...data});
        if(!reply?.ok || !reply.data)throw Error(reply?.error || (service==='qianchuan_workbench_lookup'?
          '本机抖音号列表暂时无法读写。':'本机商品清单暂时无法读写。'));
        return reply.data;
      });
      queue.current=task.catch(()=>{});
      return task;
    }
    if(action==='load'){
      const pending=[...campaignPending.current.values()].filter(write=>write.owner===scope);
      if(pending.length)return Promise.allSettled(pending.map(write=>write.task)).then(send);
    }
    return send();
  },[call]);
  const accountDirectory=useCallback((action,accounts)=>request(owner || '',action,accounts===undefined?{}:{accounts},'qianchuan_workbench_lookup'),[owner,request]);
  useEffect(()=>{
    if(!ready)return;
    let live=true;
    setError('');
    request(owner,'load').then(data=>{if(live)setSaved({...empty,...data,owner,scopeKey});})
      .catch(err=>{if(live){setSaved(null);setError(err.message);}});
    return ()=>{live=false;};
  },[owner,ready,request,revision]);
  const loaded=!!ready && saved?.scopeKey===scopeKey;
  const value=loaded?saved:empty;
  const excluded=useMemo(()=>new Set(value.excluded_products.map(row=>row.id)),[value.excluded_products]);
  function replace(patch) {
    if(current.current!==scopeKey)return;
    setSaved(previous=>previous?.owner===owner?{...previous,...patch}:previous);
  }
  function remember(key,value) {
    if(!loaded || current.current!==scopeKey)return;
    replace({[key]:value});
    request(owner,key,{[key]:value}).catch(err=>{
      if(current.current===scopeKey)setError('本次选择可用，保存失败。'+err.message);
    });
  }
  const edits=campaignWrites[owner] || {};
  function changeCampaignSwitch(key,choice) {
    if(!owner || !loaded || current.current!==scopeKey)return;
    const edit={choice};
    setCampaignWrites(all=>({...all,[owner]:{...all[owner],[key]:edit}}));
    const slot=owner+'|'+key;
    const stamp=Math.max(Math.floor((performance.timeOrigin+performance.now())*1000),
      (value.campaign_revision || 0)+1,(campaignTicks.current.get(slot) || 0)+1);
    campaignTicks.current.set(slot,stamp);
    function settle(error) {
      setCampaignWrites(all=>{
        if(all[owner]?.[key]!==edit)return all;
        const next={...all[owner]};
        if(error)next[key]={choice,error};
        else delete next[key];
        return {...all,[owner]:next};
      });
    }
    async function write() {
      const reply=await call('qianchuan_lookup_settings','campaign_switches',{owner,changes:{[key]:choice},selected_at:stamp});
      const stored=reply?.data?.campaign_switches?.[key],revision=reply?.data?.campaign_revision;
      if(!reply?.ok || !['keep','on','off'].includes(stored) || !Number.isSafeInteger(revision))
        throw Error(reply?.error || '工具箱未能核实保存结果。');
      if(campaignTicks.current.get(slot)!==stamp)return;
      if(current.current===scopeKey)setSaved(previous=>previous?.scopeKey===scopeKey
        ?{...previous,campaign_revision:Math.max(revision,previous.campaign_revision || 0),
          campaign_switches:{...previous.campaign_switches,[key]:stored}}:previous);
    }
    // Send before the operator can close the page. The database also orders late writes to this switch.
    const task=write();
    campaignPending.current.set(slot,{owner,task});
    task.then(()=>settle(''),err=>settle(err.message)).finally(()=>{
      if(campaignPending.current.get(slot)?.task===task)campaignPending.current.delete(slot);
    });
  }
  const failed=Object.entries(edits).filter(([,edit])=>edit.error);
  const campaignPreferences={owner,loaded,
    values:{...value.campaign_switches,...Object.fromEntries(Object.entries(edits).map(([key,edit])=>[key,edit.choice]))},
    saving:Object.values(edits).some(edit=>!edit.error),error:failed[0]?.[1].error,
    change:changeCampaignSwitch,retry:()=>failed.forEach(([key,edit])=>changeCampaignSwitch(key,edit.choice))};
  async function changeExclusions(action,ids) {
    if(!loaded || current.current!==scopeKey)throw Error('请先载入当前商品清单。');
    const result=await request(owner,action,{product_ids:ids});
    if(current.current!==scopeKey)throw Error('投放户已切换，请查看当前清单。');
    if(!Array.isArray(result.excluded_products))throw Error('工具箱未返回已保存的排除清单，请重读本机设置。');
    replace({excluded_products:result.excluded_products});
    return result.changed;
  }
  async function catalog(action,data) {
    if(!loaded || current.current!==scopeKey)throw Error('投放户已变更，请在当前投放户读取清单。');
    if(action==='catalog' && (!data.label || !Array.isArray(data.items) || data.items.some(p=>
      typeof p?.id!=='string' || !/^[1-9]\d{5,19}$/.test(p.id))))throw Error('清单包含无法识别的商品 ID，上次清单已保留。');
    const result=await request(owner,action,{...data,include_exclusions:true}).then(stored=>{
      if(current.current===scopeKey)setError('');
      return stored;
    }).catch(err=>{
      if(action!=='catalog')throw err;
      if(current.current===scopeKey)setError('清单已载入，本机保存失败。'+err.message);
      return {...data,updated_at:Math.floor(Date.now()/1000)};
    });
    if(current.current!==scopeKey)throw Error('投放户已变更，已结束上一个账户的读取。');
    const {excluded_products=value.excluded_products,...stored}=result;
    replace({catalog:stored,product_ids:[],excluded_products});
    return includedProducts(stored.items,new Set(excluded_products.map(row=>row.id)));
  }
  async function refreshReview(){
    if(!loaded || current.current!==scopeKey)return;
    try{const data=await request(owner,'load');replace({last_review:data.last_review || null,plan_import:data.plan_import || null});}
    catch{if(current.current===scopeKey)setError('当前结果可用，上次核对表未能重新载入。');}
  }
  return {...value,loaded,error,excluded,remember,accountDirectory,changeExclusions,refreshReview,campaignPreferences,catalogAction:catalog,reload:()=>setRevision(n=>n+1)};
}
