import {checkedReply, staleReply} from './qianchuanReply';
import React,{useEffect,useMemo,useRef,useState} from 'react';
import {repairOptions,RepairChoice,RepairReceipt} from './QianchuanExistingPlan';
import {batchFromReviews,selectedCoverage} from './qianchuanCoverage';
import {parseProductIds} from './qianchuanCatalog';
import {ArrowRight,ClipboardList,Search} from 'lucide-react';
import {bridgeError} from './QianchuanDiagnostic';
import QianchuanSavedReview from './QianchuanSavedReview';
import QianchuanLookupResults,{lookupSourceName} from './QianchuanLookupResults';
import QianchuanPlanGrouping from './QianchuanPlanGrouping';
import QianchuanLookupAccountEditor from './QianchuanLookupAccountEditor';
import {checkedLookupAccounts,maxLookupSelection,selectedLookupAccounts,selectionAfterDirectorySave} from './qianchuanLookupAccounts';

const emptyAccounts=[];
const sameGroup=(left,right)=>['advertiser_id','product_id','target_account_id'].every(key=>
  typeof left?.[key]==='string' && left[key]!=='' && left[key]===right?.[key]);

function preparedProducts(text,shop,excluded) {
  if(!text.trim())return {items:shop,error:'',skipped:0};
  let ids;
  try {ids=parseProductIds(text);}
  catch(err){return {items:[],error:err.message,skipped:0};}
  const products=new Map(shop.map(p=>[p.id,p]));
  const allowed=ids.filter(id=>!excluded?.has(id));
  return {items:allowed.map(id=>products.get(id) || {id,name:''}),error:'',skipped:ids.length-allowed.length};
}

const productKey=items=>JSON.stringify(items.map(p=>p.id).sort());
function resultSource(route,data){
  if(route!=='dual')return route==='scan'?'web':route;
  const scopes=Object.keys(data.source_scopes || {});
  if(scopes.length===1 && scopes[0]==='API')return 'api';
  if(scopes.length===1 && scopes[0]==='千川后台')return 'web';
  return scopes.includes('API') && scopes.includes('千川后台')?'dual':'legacy';
}

export default function QianchuanAccountLookup({active,scope,owner,apiAccount,channel='web',workflowStep,onWorkflowStep,ready,webReady,busy,reading,runRead,run,call,shop,library,loadCatalog,login,pendingAuth,restoring,connectForLookup,children,onPrepare,onExclude,onInvalidate,onBatchSource,onShowRepairs,independentIds,onIndependent}) {
  const accountScope=useMemo(()=>({owner:owner || ''}),[owner]);
  const liveAccountScope=useRef(accountScope),savingScope=useRef(null);
  liveAccountScope.current=accountScope;
  useEffect(()=>{
    liveAccountScope.current=accountScope;
    return ()=>{if(liveAccountScope.current===accountScope)liveAccountScope.current=null;};
  },[accountScope]);
  const [directory,setDirectory]=useState(null),[retry,setRetry]=useState(0);
  const [editorScope,setEditorScope]=useState(null),[saving,setSaving]=useState(null),[accountNotice,setAccountNotice]=useState(null);
  const entries=directory?.scope===accountScope?directory:null;
  const accounts=entries?.rows || emptyAccounts,loaded=!!entries?.rows,loadError=entries?.error || '';
  const savingAccounts=saving===accountScope,editingAccounts=editorScope===accountScope;
  const accountBusy=busy || reading || savingAccounts;
  const directoryRequest=library.accountDirectory;
  const ids=useMemo(()=>selectedLookupAccounts(accounts,library.authors),[accounts,library.authors]);
  const [text,setText]=useState(()=>library.product_ids.join('\n')),[result,setResult]=useState(null);
  const [specific,setSpecific]=useState(()=>library.product_ids.length>0);
  useEffect(()=>{if(library.catalog){setText(library.product_ids.join('\n'));setSpecific(library.product_ids.length>0);}},[library.catalog]);
  const [filter,setFilter]=useState('all'),[page,setPage]=useState(0);
  const [localStep,setLocalStep]=useState('lookup'),[selection,setSelection]=useState(null);
  const [exclusion,setExclusion]=useState(null),excluding=useRef(false);
  const notifyStep=useRef(onWorkflowStep),restoredStep=useRef(false),requestNumber=useRef(0);
  notifyStep.current=onWorkflowStep;
  function goStep(step){setLocalStep(step);notifyStep.current?.(step);}
  function showFilter(next){setFilter(next);setPage(0);}
  const [savedOpen,setSavedOpen]=useState(false);
  const [repairChoices,setRepairChoices]=useState({});
  const [record,setRecord]=useState(null),[emptyRecord,setEmptyRecord]=useState(false);
  const [restored,setRestored]=useState(false);
  const attempted=useRef(new Set()),superseded=useRef(new Map()),receiptBox=useRef(null);
  const resultBox=useRef(null);
  useEffect(()=>{
    if(!ready || !active || restored)return;
    let current=true;
    call('qianchuan_existing_plan','status',{}).then(reply=>{
      if(!current || !reply?.ok)return;
      const prior=reply.data;
      if(prior && (!owner || prior.advertiser_id===owner) && ['prepared','review','unknown'].includes(prior.status)){
        if(prior.status==='unknown' && prior.ticket_id)attempted.current.add(prior.ticket_id);
        setRecord(prior);
      }
      setRestored(true);
    }).catch(()=>{});
    return ()=>{current=false;};
  },[active,ready,call,restored,owner]);
  useEffect(()=>{
    if(!active || !ready || loaded)return;
    let current=true;
    (async()=>{
      const data=await directoryRequest('accounts');
      const rows=checkedLookupAccounts(data.accounts);
      if(current && liveAccountScope.current===accountScope)setDirectory({scope:accountScope,rows});
    })().catch(err=>{if(current && liveAccountScope.current===accountScope)setDirectory({scope:accountScope,error:err.message});});
    return ()=>{current=false;};
  },[active,ready,directoryRequest,accountScope,loaded,retry]);
  const input=useMemo(()=>preparedProducts(text,shop,library.excluded),[text,shop,library.excluded]);
  const inputKey=useMemo(()=>productKey(input.items),[input]);
  const actorKey=JSON.stringify(ids);
  const latest=useRef(null);latest.current={inputKey,actorKey,scope,channel};
  const selected=useMemo(()=>accounts.filter(a=>ids.includes(a.id)),[accounts,ids]);
  const registeredIds=useMemo(()=>accounts.map(a=>a.id),[accounts]);
  const matchingRange=result && (result.inputKey===inputKey || input.items.every(row=>result.productIds.has(row.id)));
  const current=matchingRange && result.actorKey===actorKey && result.contextOwner===owner ? result : null;
  const batch=useMemo(()=>batchFromReviews({
    owner:owner || current?.owner || '',authors:selected,current,saved:library.last_review,imported:library.plan_import,
    products:library.catalog || text.trim() || input.error?input.items:null,excluded:library.excluded,independentIds,registeredIds
  }),[owner,selected,current,library.last_review,library.plan_import,library.catalog,text,input,library.excluded,independentIds,registeredIds]);
  const targets=new Map(batch.repairs.map(p=>[p.id,p]));
  const items=(current?.items || []).filter(row=>!library.excluded.has(row.id)).map(row=>{
    const route=targets.get(row.id);
    const repairs=row.repairs.filter(o=>o.advertiser_id===batch.owner && route?.repair_account_ids.includes(o.target_account_id) &&
      (!batch.independent_account_ids.length || route.existingAccounts.some(a=>a.id===o.source_account_id && a.plan_ids.includes(o.plan_id))));
    return repairs.length===row.repairs.length?row:{...row,repairs};
  });
  const draft={owner:batch.owner,authors:batch.authors,rows:batch.rows,independent_account_ids:batch.independent_account_ids};
  // An export with no advertiser can be inspected, but it cannot grant eligibility to create or repair.
  const unscoped=current?.source==='import' && !current.owner;
  const findings=unscoped?items.map(product=>({id:product.id,product,evidence:product,sources:['import'],scope:current.scope,
    pending:true,covered:false,create:[],repair:[]})):batch.findings;
  const hasResults=!!ids.length && findings.some(row=>row.evidence);
  const productsStep=(hasResults || !!exclusion) && (workflowStep || localStep)==='products';
  const route=channel==='hybrid'?'dual':channel==='api'?'api':'scan';
  const apiReady=!!owner && apiAccount===owner;
  const channelReady=channel==='hybrid'?apiReady && webReady:channel==='api'?apiReady:!!owner && webReady;
  const canRepairHere=!!owner && channel!=='api' && webReady;
  const liveRepairItems=new Map(items.filter(row=>['web','dual'].includes(row.source) && row.repairs.length).map(row=>[row.id,row]));
  const missingRepairIds=batch.repairs.filter(p=>!liveRepairItems.has(p.id) || Date.now()/1000-liveRepairItems.get(p.id).checked_at>=100).map(p=>p.id);
  useEffect(()=>{
    if(!active || !ready || !hasResults || restoredStep.current || !current && !findings.some(f=>f.covered || f.create.length || f.repair.length))return;
    restoredStep.current=true;
    if(!workflowStep || ['lookup','products'].includes(workflowStep))goStep('products');
  },[active,ready,hasResults,workflowStep,current,findings]);
  const targetEvidence=record?.status==='prepared' && items.find(p=>p.id===record.product_id)?.accounts
    .find(a=>a.id===record.target_account_id && a.status==='covered');
  useEffect(()=>{
    if(targetEvidence && record.ticket_id)superseded.current.set(record.ticket_id,targetEvidence.plan_ids);
  },[targetEvidence,record]);
  const coveredPlans=record?.status==='prepared' && (targetEvidence?.plan_ids || superseded.current.get(record.ticket_id));
  function invalidate(){requestNumber.current++;restoredStep.current=true;setResult(null);setSelection(null);setExclusion(null);setRepairChoices({});showFilter('all');goStep('lookup');onInvalidate();}
  async function excludeProducts(requested){
    if(!onExclude || accountBusy || excluding.current)return false;
    const rowIds=new Set(findings.map(row=>row.id));
    const ids=[...new Set(requested)].filter(id=>rowIds.has(id) && !library.excluded.has(id));
    if(!ids.length)return false;
    excluding.current=true;setExclusion({working:true});
    try{
      await onExclude(ids);
      if(liveAccountScope.current!==accountScope)return false;
      const removed=new Set(ids);
      setSelection(before=>before && new Set([...before].filter(id=>!removed.has(id))));
      setExclusion({message:'已排除 '+ids.length+' 款。下次更新在售清单时仍会跳过，可在商品清单中恢复。'});
      return true;
    }catch(err){
      if(liveAccountScope.current===accountScope)setExclusion({error:err?.message || '排除未保存，请重试。'});
      return false;
    }finally{excluding.current=false;}
  }
  function rememberAuthors(chosen){
    invalidate();
    library.remember('authors',chosen);
    const separate=independentIds.filter(id=>chosen.includes(id));
    if(separate.length!==independentIds.length)onIndependent(separate);
  }
  async function saveAccounts(requested){
    if(!ready || accountBusy || !loaded || savingScope.current===accountScope || liveAccountScope.current!==accountScope)return;
    savingScope.current=accountScope;setSaving(accountScope);
    try{
      const data=await directoryRequest('save_accounts',requested);
      if(liveAccountScope.current!==accountScope)return;
      const saved=checkedLookupAccounts(data.accounts);
      const expected=new Set(requested.map(a=>a.id.toLowerCase()));
      if(saved.length!==expected.size || saved.some(a=>!expected.has(a.id.toLowerCase())))throw Error('保存后返回的账号与提交清单不一致，请重新读取。');
      const chosen=selectionAfterDirectorySave(accounts,ids,saved);
      rememberAuthors(chosen);
      setDirectory({scope:accountScope,rows:saved});
      setEditorScope(null);setSavedOpen(false);
      setAccountNotice({scope:accountScope,text:'已保存 '+saved.length+' 个抖音号，本次勾选 '+chosen.length+' 个。'});
    }finally{
      if(savingScope.current===accountScope)savingScope.current=null;
      if(liveAccountScope.current===accountScope)setSaving(null);
    }
  }
  function editIds(value) {
    invalidate();setText(value);
    const parsed=preparedProducts(value,[]);
    if(!parsed.error)library.remember('product_ids',parsed.items.map(row=>row.id));
  }
  const sameRepair=(a,b)=>['product_id','plan_id','source_account_id','target_account_id'].every(k=>a?.[k]===b?.[k]) &&
    (!a?.advertiser_id || !b?.advertiser_id || a.advertiser_id===b.advertiser_id);
  const allowed=canRepairHere && record?.status==='prepared' && !coveredPlans && !!record.ticket_id && !attempted.current.has(record.ticket_id) &&
    items.some(p=>['web','dual'].includes(p.source) && p.repairs.filter(o=>sameRepair({...o,product_id:p.id},record) &&
      (p.repairs.length===1 || repairChoices[p.id]===o.key)).length===1);
  const pendingFor=(row,option)=>record?.status==='unknown' && option && sameGroup(record,{...option,product_id:row.id}) ? record : null;
  function repair(kind,row,option) {
    if(reading)return;
    if(!canRepairHere && kind!=='status')return;
    if(kind==='confirm' && !allowed)return;
    if(kind==='prepare' && (!current || liveRepairItems.get(row.id)!==row || !row.repairs.includes(option) || pendingFor(row,option)))return;
    const context=kind==='prepare'?{product_id:row.id,advertiser_id:option.advertiser_id,plan_id:option.plan_id,
      source_account_id:option.source_account_id,target_account_id:option.target_account_id}:record;
    const payload=kind==='prepare'?context:kind==='status'?{}:{ticket_id:context?.ticket_id};
    const names={prepare:'准备已有计划的补号和视频…',confirm:'保存本次补号和视频…',reconcile:'核对已有计划更新结果…',status:'读取最近补号回执…'};
    run(names[kind],async()=>{
      setEmptyRecord(false);
      if(kind==='prepare' && record?.status!=='unknown')setRecord(null);
      if(kind==='confirm'){
        attempted.current.add(context.ticket_id);
        setRecord({...context,status:'unknown',message:'已发送保存请求，请核对官方回执。'});
      }
      const reply=await call('qianchuan_existing_plan',kind,payload);
      if(!reply?.ok)throw bridgeError(reply,'未取得已有计划回执，请核对本次操作。');
      const data=reply.data;
      if(kind==='status')setRestored(true);
      if(kind==='status' && (!data || (owner && data.advertiser_id!==owner))){
        if(record?.status!=='unknown'){setRecord(null);setEmptyRecord(true);}
        return;
      }
      if(!['prepared','updated','unchanged','review','unknown'].includes(data?.status))throw Error('已有计划回执状态无法识别。');
      const originalPending=kind==='prepare' && data.status==='unknown' && !!data.ticket_id &&
        typeof data.plan_id==='string' && /^[1-9]\d{5,19}$/.test(data.plan_id) && sameGroup(context,data);
      if(kind!=='status' && !sameRepair(context,data) && !originalPending)throw Error('回执中的商品、计划或抖音号与本次操作不符，请核对。');
      if(['confirm','reconcile'].includes(kind) && data.ticket_id!==context.ticket_id)throw Error('回执票据改变，请重新核对。');
      const next={...(kind==='status' || originalPending?{}:context),...data};
      if(originalPending)next.message='已恢复该商品和目标号在原计划 '+data.plan_id+' 的待核对回执。'+(data.message || '请核对原计划的保存结果。');
      const saveNotAttempted=kind==='confirm' && next.status==='prepared' && data.save_not_attempted===true;
      if(saveNotAttempted)attempted.current.delete(next.ticket_id);
      if(next.status==='unknown' && next.ticket_id)attempted.current.add(next.ticket_id);
      if(next.status==='prepared' && attempted.current.has(next.ticket_id)){next.status='unknown';next.message='本次保存已请求，请继续核对官方回执。';}
      setRecord(next);
      if(saveNotAttempted)invalidate();
      if(['confirm','reconcile'].includes(kind) && ['updated','unchanged'].includes(next.status) && context.product_id){
        check(route,false,[context.product_id]);
      }
      requestAnimationFrame(()=>receiptBox.current?.scrollIntoView({block:'nearest'}));
    });
  }
  const repeatCheck=useRef(null);
  repeatCheck.current=(...args)=>{if(ready && !busy && !reading && ids.length && !input.error)check(...args);};
  function check(kind,pendingOnly=false,supplement=null,repairLookup=false) {
    if(kind!=='import' && (kind!==route || !channelReady || latest.current.channel!==channel))return;
    if(liveAccountScope.current!==accountScope || latest.current.inputKey!==inputKey || latest.current.actorKey!==actorKey || latest.current.scope!==scope)return;
    const pendingIds=supplement?new Set(supplement):pendingOnly?new Set(batch.pendingIds):null;
    if(pendingOnly && !pendingIds?.size)return;
    const needCatalog=!pendingIds && !library.catalog && !text.trim() && !input.items.length && kind!=='import';
    const stamp=++requestNumber.current;
    runRead(kind==='import'?'读取含抖音号的本机计划明细…':needCatalog?'正在后台读取在售商品并核对已有计划…':'正在通过'+lookupSourceName(kind)+'核对已有计划…',async()=>{
      const full=needCatalog?await loadCatalog():input.items.length?input.items:findings.map(f=>f.product);
      if(liveAccountScope.current!==accountScope || requestNumber.current!==stamp || latest.current.actorKey!==actorKey || latest.current.scope!==scope ||
          kind!=='import' && latest.current.channel!==channel)return;
      if (full===staleReply) return;
      const source=pendingIds?full.filter(p=>pendingIds.has(p.id)):full;
      if(!source?.length)throw Error('当前没有参与查漏的商品。可查看「放大商品清单」，或更新在售商品。');
      const payload={shop_products:source,account_ids:ids,...(pendingIds?{supplement:true}:{})};
      if(repairLookup)payload.purpose='repair';
      const reply=kind==='api'?await call('qianchuan','lookup_plans',{...payload,expected_advertiser_id:apiAccount}):
        await call('qianchuan_workbench_lookup',kind,{...payload,...(owner?{expected_account_id:owner}:{})});
      if (checkedReply(reply,'按抖音号核对计划失败。')===staleReply) return;
      const data=reply.data;
      if(data==null)return;
      if(liveAccountScope.current!==accountScope || requestNumber.current!==stamp || latest.current.scope!==scope || latest.current.actorKey!==actorKey ||
          !needCatalog && latest.current.inputKey!==inputKey)return;
      if(kind!=='import' && owner && data.advertiser_id!==owner)throw Error('返回的计划归属与当前投放户不同，请切回对应账户重新查漏。');
      if(!Array.isArray(data.items))throw Error('未取得逐商品核对结果。');
      const byProduct=new Map(),checkedAt=Math.floor(Date.now()/1000),sourceName=resultSource(kind,data);
      for(const row of data.items)byProduct.set(row.id,byProduct.has(row.id)?null:row);
      const rows=source.map(p=>{
        const answer=byProduct.get(p.id);
        const coverage=selectedCoverage(answer,selected);
        const missing=coverage.accounts.filter(a=>a.status==='missing').map(a=>a.id);
        const repairs=repairOptions(answer,accounts).filter(o=>missing.includes(o.target_account_id) && (!owner || o.advertiser_id===owner));
        const productIds=[...new Set([...(answer?.product_plans?.plan_ids || []),...coverage.accounts.flatMap(a=>a.plan_ids)]
          .filter(id=>typeof id==='string' && /^[1-9]\d{5,19}$/.test(id)))];
        const productPlans={ids:productIds,status:productIds.length?'listed':answer?.product_plans?.status==='none'?'none':'unknown',
          conflict:!!answer?.product_plans?.conflict};
        return {...p,name:p.name || (answer?.name!==p.id && answer?.name) || '',...coverage,source:sourceName,source_scope:data.scope,coverage_accounts:answer?.coverage_accounts,
          coverage_account_ids:answer?.coverage_account_ids,productPlans,checked_at:checkedAt,status:answer?.action_blocked?'review':coverage.status,
          repairs:answer?.action_blocked?[]:repairs,blocked:!!answer?.action_blocked,
          repairHint:missing.length && typeof answer?.repair_hint==='string'?answer.repair_hint:''};
      });
      const updated=new Map(rows.map(row=>[row.id,row]));
      const identifiedOwner=kind==='import'?data.file_owner || '':data.advertiser_id;
      const previous=pendingIds && identifiedOwner && current?.owner===identifiedOwner?current.items:[];
      const previousIds=new Set(previous.map(row=>row.id));
      const merged=[...previous.map(row=>updated.get(row.id) || row),...rows.filter(row=>!previousIds.has(row.id))];
      const rowSources=new Set(merged.map(row=>row.source));
      setRepairChoices({});setPage(0);if(!pendingIds)setFilter('all');
      setResult({inputKey:needCatalog?productKey(full):inputKey,productIds:new Set(full.map(row=>row.id)),actorKey,contextOwner:owner,items:merged,owner:identifiedOwner || '',
        at:checkedAt,supplement:!!pendingIds && (!previous.length || current.supplement),scope:data.scope,warnings:data.warnings,
        rateLimited:data.rate_limited,complete:data.complete,source:rowSources.size>1?'mixed':sourceName,sourceScopes:data.source_scopes});
      restoredStep.current=true;goStep('products');
      void library.refreshReview();
      requestAnimationFrame(()=>{if(resultBox.current?.offsetParent)resultBox.current.scrollIntoView({block:'start'});});
    },{kind:needCatalog?'shop':kind==='scan'?'qianchuan':null,label:kind==='import'?'重新选择计划明细':'重新核对本批商品',retry:()=>repeatCheck.current?.(kind,pendingOnly,supplement,repairLookup)});
  }
  const knownEmpty=!input.items.length && (!!text.trim() || !!library.catalog);
  const enabled=ready && !accountBusy && selected.length>0 && !input.error && !knownEmpty;
  const batchAction=useRef(null);
  batchAction.current=kind=>{
    if(!enabled)return;
    if(kind==='import'){check('import');return;}
    if(kind==='repairs'){
      if(!canRepairHere || !batch.repairs.length)return;
      showFilter('repair');onShowRepairs();goStep('products');
      if(missingRepairIds.length)check(route,false,missingRepairIds,true);
      else requestAnimationFrame(()=>resultBox.current?.scrollIntoView({block:'start'}));
      return;
    }
    if(!channelReady)return;
    const subset=batch.pendingIds.length && (batch.pendingIds.length<batch.total || !input.items.length)?batch.pendingIds:null;
    check(route,false,subset);
  };
  useEffect(()=>{
    onBatchSource({...batch,contextOwner:owner,sessionScope:scope,catalog:library.catalog,excluded:library.excluded,
      savedReview:library.last_review,importReview:library.plan_import,authorSelection:library.authors,independentSelection:independentIds,
      accounts,hasList:!!library.catalog || !!text.trim(),inputError:input.error,loadError,
      importNeedsOwner:current?.source==='import' && !current.owner,
      canRead:channelReady,canRepair:canRepairHere,run:kind=>batchAction.current?.(kind)});
  },[onBatchSource,batch,owner,scope,library.catalog,library.excluded,library.last_review,library.plan_import,library.authors,accounts,text,input.error,loadError,current,channelReady,canRepairHere,independentIds]);
  const allExcluded=knownEmpty && (input.skipped>0 || !text.trim() && library.catalog?.items.length>0);
  function renderRepair(finding) {
    if(!canRepairHere)return <small>{channel==='api'?'切换为千川网页登录，可在已有计划上补号。':'连接本户的千川网页登录后可处理。'}</small>;
    const p=liveRepairItems.get(finding.id);
    if(!p)return <small>{finding.evidence?.repairHint || '先核实可补号的原计划，再选择计划 ID。'}</small>;
    return <RepairChoice row={p} busy={accountBusy} blocked={!restored} pendingFor={o=>pendingFor(p,o)} choice={repairChoices[p.id]}
      onChoice={key=>setRepairChoices(choices=>({...choices,[p.id]:key}))} onPrepare={(r,o)=>repair('prepare',r,o)}/>;
  }
  return <section className="qc-lookup" aria-label="按抖音号查计划"><div className="qc-workgrid" hidden={productsStep}>
    <div className="qc-card qc-steps"><div className="qc-step"><div className="qc-step-title"><span aria-hidden="true">2</span><h2>选择查漏范围</h2></div>
    {children}
    {specific?<><label className="qc-lookup-input">指定商品 ID<textarea rows={2} disabled={busy || reading} value={text} placeholder="粘贴一次即可，下次会记住" onChange={event=>editIds(event.target.value)}/></label>
      <button type="button" className="qc-link" disabled={busy || reading} onClick={()=>{editIds('');setSpecific(false);}}>使用全部在售商品</button></>:
      <button type="button" className="qc-link" disabled={!ready || busy || reading} onClick={()=>setSpecific(true)}>仅查指定商品</button>}
    {input.skipped>0 && <p className="qc-help">指定的 ID 中已跳过 {input.skipped} 款已排除商品。</p>}
    {input.error && <p className="qc-alert error" role="alert">{input.error}</p>}</div>
    <div className="qc-step"><div className="qc-step-title"><h3>选择要核对的抖音号</h3>
      <button type="button" className="qc-manage-accounts" aria-expanded={editingAccounts} disabled={!ready || accountBusy || !loaded}
        onClick={()=>{setAccountNotice(null);setEditorScope(editingAccounts?null:accountScope);}}>管理抖音号</button></div>
    {editingAccounts && <QianchuanLookupAccountEditor accounts={accounts} saving={savingAccounts} disabled={!ready || busy || reading}
      onCancel={()=>setEditorScope(null)} onSave={saveAccounts}/>}
    <div className={'qc-controls qc-authors'+(accounts.length>8?' qc-authors-scroll':'')}>{accounts.map(a=><label className="qc-check" key={a.id}><input type="checkbox"
      disabled={!ready || accountBusy || (!ids.includes(a.id) && ids.length>=maxLookupSelection)} checked={ids.includes(a.id)} onChange={()=>{
      setAccountNotice(null);rememberAuthors(ids.includes(a.id)?ids.filter(id=>id!==a.id):[...ids,a.id]);
    }}/><span>{a.name}{a.name!==a.id && <small>{a.id}</small>}</span></label>)}
    {loaded && !accounts.length && !editingAccounts && <span className="qc-help">当前列表为空，可在「管理抖音号」中添加。</span>}
    {loadError && <><span role="alert">{loadError}</span><button disabled={!ready || busy} onClick={()=>setRetry(retry+1)}>重读本店抖音号</button></>}</div>
    {accountNotice?.scope===accountScope && <p className="qc-help" role="status">{accountNotice.text}</p>}
    {accounts.length>maxLookupSelection && <p className="qc-help">每批最多选 {maxLookupSelection} 个号，当前已选 {ids.length} 个。</p>}
    <QianchuanPlanGrouping accounts={selected} independentIds={independentIds} onChange={onIndependent} disabled={accountBusy}/>
    {channel!=='api' && !webReady && login}</div></div>
    <aside className="qc-card qc-review"><div className="qc-review-label"><ClipboardList size={17}/><h2>本次核对</h2></div>
      <dl><div><dt>投放户</dt><dd>{owner || (restoring?'正在连接':'尚未连接')}</dd></div><div><dt>商品范围</dt><dd>{input.items.length || knownEmpty?(text.trim()?'指定商品':'已存清单')+' · '+input.items.length+' 款':'读取全部在售商品'}</dd></div>
        <div><dt>抖音号</dt><dd>{selected.map(a=>a.name).join('、') || '尚未勾选'}</dd></div>
        <div><dt>下次查询方式</dt><dd>{lookupSourceName(route)}</dd></div></dl>
      <p>{restoring?'正在后台检查已有连接。':!selected.length?'请勾选要核对的抖音号。':input.error?'请检查指定商品 ID。':allExcluded?'所选范围内的商品均已排除。可在「放大商品清单」中恢复。':knownEmpty?'当前范围为 0 款。可更新在售商品或修改指定 ID。':hasResults?'已核对的商品可直接进入下一步。':!channelReady?'请连接当前选择的查询方式。':!input.items.length?'首次查漏会从已登录抖店读取在售商品。':'将用这份清单查询最新计划。'}</p>
      {channel!=='web' && !apiReady?<button className="qc-primary" disabled={restoring || !ready || accountBusy || !connectForLookup} onClick={connectForLookup}>{restoring?'正在恢复连接…':pendingAuth?'查看授权进度':'连接千川 API'}</button>:
        <button className="qc-primary" disabled={!enabled || knownEmpty || !channelReady} onClick={()=>check(route)}><Search size={15}/>一键查漏</button>}
      {hasResults && <button type="button" className="qc-continue" disabled={accountBusy} onClick={()=>goStep('products')}>继续选择处理商品（{findings.length}款）<ArrowRight size={14}/></button>}
      {library.last_review && <button className="qc-link" onClick={()=>setSavedOpen(true)}>查看上次核对表（{library.last_review.items.filter(p=>!library.excluded.has(p.id)).length} 款）</button>}
      <details className="qc-source-options"><summary>导入计划明细核对</summary><button className="qc-link" disabled={!enabled || !input.items.length} onClick={()=>check('import')}>选择计划明细文件</button></details>
    </aside></div>
    {savedOpen && library.last_review && <QianchuanSavedReview record={library.last_review} excluded={library.excluded}
      allowContinue={hasResults && owner===library.last_review.owner && !accountBusy}
      onContinue={()=>{setSavedOpen(false);goStep('products');}} onClose={()=>setSavedOpen(false)}/>}
    {productsStep && <QianchuanLookupResults resultRef={resultBox} findings={findings} authors={selected} draft={unscoped?null:draft}
      selection={selection} onSelection={setSelection} busy={accountBusy || exclusion?.working} onPrepare={onPrepare} onBack={()=>goStep('lookup')}
      onExclude={onExclude?excludeProducts:null} exclusion={exclusion}
      result={current} saved={!current} filter={filter} onFilter={showFilter} page={page} onPage={setPage} renderRepair={renderRepair}
      onRetry={enabled && channelReady && !unscoped?()=>check(route,true):null}
      onReadRepairs={enabled && channelReady && canRepairHere && !unscoped?()=>{showFilter('repair');check(route,false,missingRepairIds,true);}:null}
      repairCount={missingRepairIds.length}/>}
    <div ref={receiptBox} className={record?'qc-card':'qc-record-link'} hidden={!record && (!productsStep || channel==='api')}><RepairReceipt record={record} accounts={accounts} allowed={allowed} coveredPlans={coveredPlans} ready={canRepairHere} busy={busy}
      onConfirm={()=>repair('confirm')} onReconcile={()=>repair('reconcile')} onRestore={()=>repair('status')}/>
      {!restored && items.some(p=>p.repairs.length) && <p className="qc-help">请先读取最近补号回执，再准备更新已有计划。</p>}
      {emptyRecord && <p className="qc-help">暂无需要确认或核对的补号记录。</p>}</div>
  </section>;
}
