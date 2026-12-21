import {bridgeError,Diagnostic} from './QianchuanDiagnostic';
import React,{useEffect,useMemo,useRef,useState} from 'react';
import {checkedReply,staleReply} from './qianchuanReply';
import {draftSummary} from './qianchuanDraft';
import QianchuanWebBatch from './QianchuanWebBatch';
import QianchuanBatchRoster from './QianchuanBatchRoster';
import QianchuanPlanGrouping from './QianchuanPlanGrouping';
import {groupPlanName} from './qianchuanPlanGroups';
import {batchRoster,rosterQueue,rosterSetKey,scopedRosterJob} from './qianchuanRoster';
import {useQianchuanRosterCache} from './useQianchuanBatchAccounts';
import {QianchuanNames,usePlanNames} from './QianchuanNames';
import './qianchuanPrepareWizard.css';

const caption = {search:'已到选品搜索',accounts:'已读取本款候选号',filled:'已处理官方草稿',manual:'需要手动核对'};
const videoStatus={eligible_empty:'无可选视频',added:'已添加',matched:'已匹配',unknown:'待核对',unchecked:'未完成核对',manual:'需手动核对',
  skipped:'已跳过',unavailable:'当前不可用',not_requested:'未要求添加',verified:'已核对',empty:'无可选视频'};
const choices=[['keep','沿用官方'],['on','开启'],['off','关闭']];
const features=[['smart_coupon','智能优惠券'],['aigc_creative','AIGC 动态创意'],['commission','含达人佣金出价']];
const officialSwitches={smart_coupon:'keep',aigc_creative:'keep',commission:'keep'};
const explain=v=>choices.find(([k])=>k===v)?.[1];
function previousChannel(owner) {
  try{const mode=window.localStorage.getItem('qc-roster-channel:'+owner);return ['web','api'].includes(mode)?mode:'';}catch{return '';}
}
function readback(settings) {
  const values={...settings,smart_coupon:settings.smart_coupon ?? settings.smart_coupon_enabled,
    aigc_creative:settings.aigc_creative ?? settings.aigc_enabled};
  return [['auto_accounts','联盟合作达人自动投'],['auto_budget','智能防停投'],['commission','含达人佣金出价'],
    ['smart_coupon','智能优惠券'],['aigc_creative','AIGC 动态创意']].map(([key,label])=>label+' '+(typeof values[key]==='boolean'?(values[key]?'开启':'关闭'):'待核对')).join(' · ');
}

function BatchSource({source,busy,rosterBusy,active,login,goScan,onConnect,onReadCatalog,onImportCatalog,onAuthors,reuse}) {
  const [queued,setQueued]=useState('');
  const scope=source && JSON.stringify([source.owner,source.authors.map(a=>a.id),source.repairs.map(p=>p.id)]);
  useEffect(()=>{
    if(!queued)return;
    if(!active || scope!==queued || !source?.canRepair){setQueued('');return;}
    if(!rosterBusy && !busy){setQueued('');source.run('repairs');}
  },[queued,scope,active,rosterBusy,busy,source]);
  if(!source)return <p className="qc-help qc-summary" role="status">正在载入商品清单和计划核对结果…</p>;
  if(source.inputError)return <p className="qc-alert">{source.inputError} <button onClick={goScan}>修改指定商品 ID</button></p>;
  const pending=source.pendingIds.length;
  const checked=source.authors.map(a=>a.id);
  const stamp=Math.max(0,...source.sources.map(s=>Number(s.at) || 0));
  const time=stamp?new Date(stamp*1000).toLocaleString('zh-CN',{timeZone:'Asia/Shanghai',month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'}):'';
  const origin=source.sources.some(r=>r.source==='import')?'已采用导入的计划明细':'已采用计划核对结果';
  return <div className="qc-batch-source">
    {source.total>0?<><p>{source.hasList?'清单共':'上次核对范围共'} {source.total} 款 · 新建 {source.rows.length} 款 · 补号 {source.repairs.length} 款 · 已覆盖 {source.covered} 款{pending>0?' · 待核对 '+pending+' 款':''}</p>
      {source.sources.length>0 && <small>{origin}{time?' · '+time:''}{source.owner?' · 投放户 '+source.owner:''}</small>}
      {source.repairs.length>0 && <div className="qc-repair-list">
        <details><summary>查看需要补号的 {source.repairs.length} 款商品</summary>
          <div className="qc-scroll"><table><thead><tr><th>商品</th><th>已有计划的抖音号</th><th>要补的抖音号</th></tr></thead><tbody>
            {source.repairs.map(p=><tr key={p.id}><td>{p.name || '商品'}<small>{p.id}</small></td>
              <td>{p.existingAccounts.map(a=><span key={a.id}>{source.accounts.find(h=>h.id===a.id)?.name || a.id}<small>{a.plan_ids.join('、')}</small></span>)}{!p.existingAccounts.length && '等待读取原计划'}</td>
              <td>{p.accounts.filter(a=>p.repair_account_ids.includes(a.id)).map(a=>a.name).join('、')}</td></tr>)}</tbody></table></div></details>
        <div className="qc-controls">{source.canRepair?<button disabled={busy || !!queued} onClick={()=>rosterBusy?setQueued(scope):source.run('repairs')}>处理补号（{source.repairs.length} 款）</button>:
          <>{login}<small>连接该投放户的千川网页后，即可核实原计划并补号。</small></>}</div>
        {queued && <small role="status">后台正在读取整批可选号，完成后会自动打开本批补号清单。 <button onClick={()=>setQueued('')}>取消等候</button></small>}
      </div>}
      {pending>0 && <p className="qc-help">{source.sources.length?'其余商品缺少当前所选号的完整计划记录。':'商品清单已载入，可以在这里核对所选号的计划。'}</p>}
      {!pending && source.covered===source.total && <p className="qc-help">每款商品都已覆盖所选抖音号。</p>}</>:
      <p>{source.hasList?'当前范围内没有可参与的商品。':'还没有商品清单。'}</p>}
    {!!source.loadError && <p className="qc-alert" role="alert">{source.loadError} <button onClick={goScan}>查看选号</button></p>}
    {source.importNeedsOwner && <p className="qc-help">已读取计划表，表内记录尚未对应到单一投放户。可以在这里用已登录的账户核对。</p>}
    {source.total>0 && pending>0 && !source.rows.length && !!source.accounts.length && <div className="qc-controls qc-authors">
      {source.accounts.map(a=><label className="qc-check" key={a.id}><input type="checkbox" checked={checked.includes(a.id)} disabled={busy}
        onChange={()=>onAuthors(checked.includes(a.id)?checked.filter(v=>v!==a.id):[...checked,a.id])}/>{a.name}</label>)}</div>}
    {source.total>0 && pending>0 && <div className="qc-controls">
      {source.canRead?<button className="qc-primary" disabled={busy || rosterBusy || !checked.length} onClick={()=>source.run('check')}>
        核对{source.total===pending?'这':'剩余'} {pending} 款并准备</button>:<>{login}<button disabled={busy} onClick={onConnect}>连接工作台</button></>}
      {source.hasList && <button disabled={busy || !checked.length} onClick={()=>source.run('import')}>导入计划明细</button>}</div>}
    {source.total===0 && <div className="qc-controls">{reuse}
      <button disabled={busy} onClick={onImportCatalog}>导入商品表</button>
      <button disabled={busy} onClick={onReadCatalog}>读取抖店在售商品</button>
      {source.hasList && <button disabled={busy} onClick={goScan}>调整商品范围</button>}</div>}
  </div>;
}

export default function QianchuanPrepare({onRestoreProducts,goScan,login,sessionOwner,jobState,requiredOwner,products,catalogProducts,selected,lookupAuthors,active,localReady,shopReady,ready,busy,run,call,onDraft,
  showSource,source,reading,onConnect,onReadCatalog,onImportCatalog,onAuthors,reuse,campaignPreferences,apiRosterOwner,webChecking,progressHost,viewingSavedBatch=false,independentIds=[],onIndependent,
  taskHost,taskFocus,onSelectTask,onTaskWorking,onTaskLock,preparationStep,onPreparationStep,channel:executionChannel}) {
  const [budget,setBudget]=useState(''), [roi,setRoi]=useState('');
  const [includeVideos,setInclude]=useState(true), [pauseWhenEmpty,setPause]=useState(false);
  const [unassignedSwitches,setUnassignedSwitches]=useState({});
  const [autoAccounts,setAutoAccounts]=useState(false);
  const [freeIds,setAccountIds]=useState([]), [focused,setFocused]=useState('');
  const [draftGroup,setDraftGroup]=useState('');
  const [unchecked,setUnchecked]=useState([]);
  const accountIds=lookupAuthors?lookupAuthors.map(a=>a.id).filter(id=>!unchecked.includes(id)):freeIds;
  function choose(ids) {
    if(lookupAuthors)setUnchecked(lookupAuthors.map(a=>a.id).filter(id=>!ids.includes(id)));
    else setAccountIds(ids);
  }
  const [manualCatalog,setCatalog]=useState({}), [reports,setReports]=useState({});
  const [trackedJob,setTrackedJob]=useState('');
  const expectedOwner=requiredOwner || sessionOwner || '';
  const selectionKey=rosterSetKey(selected);
  const authorKey=rosterSetKey(lookupAuthors?.map(a=>a.id));
  const accountKey=rosterSetKey(accountIds);
  const job=scopedRosterJob(jobState.job,expectedOwner,selected,accountIds);
  const liveJob=job && (job.state==='running' || job.job_id===trackedJob)?job:null;
  const jobReading=jobState.working || jobState.job.state==='running';
  const [note,setNote]=useState(null), [showBatch,setShowBatch]=useState(false);
  const [previewHost,setPreviewHost]=useState(null);
  const [localStep,setLocalStep]=useState('settings');
  const fixedChannel=executionChannel!==undefined;
  const configuring=!viewingSavedBatch && (!fixedChannel || executionChannel==='web');
  const step=(preparationStep || localStep)==='review'?'review':'settings';
  function changeStep(next) {
    if(busy)return;
    setLocalStep(next);
    onPreparationStep?.(next);
  }
  useEffect(()=>{setCatalog({});setReports({});setAccountIds([]);setUnchecked([]);setFocused('');setNote(null);setShowBatch(false);setAutoAccounts(false);setLocalStep('settings');},[expectedOwner,authorKey]);
  useEffect(()=>{
    if(!active)setTrackedJob('');
    else if(job?.state==='running')setTrackedJob(job.job_id);
  },[active,job?.state,job?.job_id]);
  const rows=products.filter(p=>selected.includes(p.id));
  const hasWeb=!!expectedOwner && sessionOwner===expectedOwner && ready;
  const hasApi=!!expectedOwner && apiRosterOwner===expectedOwner;
  const previous=useMemo(()=>fixedChannel?'':previousChannel(expectedOwner),[expectedOwner,fixedChannel]);
  const [choice,setChoice]=useState(null);
  const channel=fixedChannel?executionChannel:(choice?.owner===expectedOwner && choice.mode) || previous ||
    (expectedOwner && sessionOwner===expectedOwner?'web':hasApi && !webChecking?'api':'');
  function chooseChannel(mode) {
    if(fixedChannel)return;
    setChoice({owner:expectedOwner,mode});
    try{window.localStorage.setItem('qc-roster-channel:'+expectedOwner,mode);}catch{}
  }
  useEffect(()=>{if(!fixedChannel && hasWeb && !previous && choice?.owner!==expectedOwner)chooseChannel('web');},[fixedChannel,hasWeb,expectedOwner,previous,choice?.owner]);
  const readMode=(channel==='web' && hasWeb) || (!fixedChannel && channel==='api' && hasApi)?channel:'';
  const rosterReady=!!readMode;
  const local=useQianchuanRosterCache(call,active && configuring && localReady,expectedOwner,rows,accountIds,
    liveJob && liveJob.state!=='running'?liveJob.job_id+'|'+liveJob.attempt:'');
  const preferencesReady=!expectedOwner || (campaignPreferences?.owner===expectedOwner && campaignPreferences.loaded);
  const switches={...officialSwitches,...(expectedOwner?(preferencesReady?campaignPreferences.values:{}):unassignedSwitches)};
  function chooseSwitch(key,value) {
    if(!preferencesReady)return;
    if(expectedOwner)campaignPreferences.change(key,value);
    else setUnassignedSwitches(previous=>({...previous,[key]:value}));
  }
  const now=Date.now()/1000;
  const catalog=Object.fromEntries(local.rows.filter(r=>r.cache_source==='attempt' || !Number.isFinite(r.expires_at) || r.expires_at>now).map(r=>[r.product_id,r]));
  for(const r of liveJob?.rows || []) {
    const stored=catalog[r.product_id];
    if((Number.isFinite(r.expires_at) && r.expires_at<=now) || (liveJob.state!=='running' && stored?.evidence_at>r.evidence_at))continue;
    catalog[r.product_id]={...r,account_id:r.account_id || expectedOwner,inJob:true};
  }
  for(const [id,r] of Object.entries(manualCatalog))if(r && r.account_id===expectedOwner && r.expires_at>now)catalog[id]=r;
  const separate=accountIds.filter(id=>independentIds.includes(id));
  const roster=batchRoster(rows,catalog,accountIds,true,expectedOwner,separate);
  const queue=rosterQueue(roster.rows);
  const plannedRows=roster.rows.filter(r=>r.targets.length);
  const names=usePlanNames(plannedRows,catalogProducts,{owner:expectedOwner || '',active:active && configuring,localReady,shopReady,reading:jobReading,call});
  const product=rows.find(p=>p.id===focused) || rows[0];
  const current=product && catalog[product.id];
  const lines=plannedRows.flatMap(row=>row.groups.map(group=>{
    const naming=names.byId.get(row.id);
    const name=groupPlanName(naming?.plan_name,group);
    const issue=row.issues.find(value=>group.ids.includes(value.id));
    const reason=!group.effective.length?issue?.reason || row.entry?.message || '本组投放资格待核实':naming?.status!=='ready'?naming?.reason || '计划名称待核实':
      name.length>50?'计划名加上抖音号后超过 50 个字符':'';
    return {row,group,name,reason,key:JSON.stringify([row.id,group.kind,group.ids])};
  }));
  const thisLines=product?lines.filter(line=>line.row.id===product.id):[];
  const line=thisLines.find(l=>l.key===draftGroup) || thisLines.find(l=>!l.reason) || thisLines[0];
  const snapshot=JSON.stringify([Number(budget),Number(roi),[...accountIds].sort(),includeVideos,pauseWhenEmpty,switches,autoAccounts]);
  const signatureFor=l=>l?JSON.stringify([snapshot,catalog[l.row.id]?.account_id,l.group.effective,l.name]):'';
  const currentReport=l=>l && reports[l.key]?.signature===signatureFor(l)?reports[l.key].data:null;
  const report=currentReport(line);
  const videoResults=report?.video_results || report?.video_matches || [];
  const options={includeVideos,pauseWhenEmpty,autoAccounts};
  const accounts=current?.accounts || [];
  const knownAccounts=new Map([...roster.people,...(source?.accounts || []),...(lookupAuthors || [])].map(a=>[a.id,a.name]));
  const thisRow=product && roster.rows.find(r=>r.id===product.id);
  const effective=line?.group.effective || [],eligible=thisRow?.eligible || [];
  const valid=preferencesReady && Number.isFinite(Number(budget)) && Number(budget)>0 && Number.isFinite(Number(roi)) && Number(roi)>0;
  const common={account_ids:accountIds,independent_account_ids:separate,product_target_accounts:Object.fromEntries(plannedRows.map(r=>[r.id,r.targets])),
    require_all_accounts:true,verify_new_products:!!lookupAuthors,auto_accounts:autoAccounts,include_videos:includeVideos,pause_when_empty:pauseWhenEmpty,budget:Number(budget),roi:Number(roi),
    ...Object.fromEntries(features.filter(([k])=>switches[k]!=='keep').map(([k])=>[k,switches[k]==='on'])),naming:names.naming};
  const publishable=roster.owner && names.codes.settled?lines.filter(l=>!l.reason).length:0;
  const index=product ? rows.indexOf(product) : 0;
  function focus(id){setFocused(id);setNote(null);}
  async function readBatch(ids,refresh=false) {
    if(!configuring || !rosterReady || busy || jobReading || !ids.length)return;
    const requested=new Set(ids);
    const items=rows.filter(p=>requested.has(p.id)).map(p=>({id:p.id,name:p.name || ''}));
    if(!items.length)return;
    const state=await jobState.act('start',{products:items,advertiser_id:expectedOwner,account_ids:accountIds,
      read_mode:readMode,...(refresh?{force_refresh:true}:{})});
    if(!state?.job_id)return;
    setTrackedJob(state.job_id);
    setCatalog(prev=>Object.fromEntries(Object.entries(prev).filter(([id])=>!requested.has(id))));
    setReports(prev=>Object.fromEntries(Object.entries(prev).filter(([,r])=>r && !requested.has(r.product_id))));
    setNote(null);
  }
  const attempted=useRef(new Map());
  const attemptScope=JSON.stringify([expectedOwner,accountKey]);
  function markAttempted(ids) {
    const seen=attempted.current.get(attemptScope) || new Set();
    for(const id of ids)seen.add(id);
    attempted.current.set(attemptScope,seen);
  }
  async function manualRead(ids,refresh=false) {
    markAttempted(ids);
    await readBatch(ids,refresh);
  }
  const pendingLookup=showSource && !!source?.pendingIds.length;
  const pendingKey=rosterSetKey(queue.pending);
  useEffect(()=>{
    if(!configuring || !lookupAuthors || !accountIds.length || !active || readMode!=='web' || busy || reading || pendingLookup || jobReading ||
      !jobState.loaded || !local.loaded || !names.codes.settled)return;
    const seen=attempted.current.get(attemptScope);
    const missing=queue.pending.filter(id=>!seen?.has(id));
    if(missing.length){markAttempted(missing);void readBatch(missing);}
  },[configuring,!!lookupAuthors,accountKey,active,readMode,busy,reading,pendingLookup,jobReading,jobState.loaded,
    local.loaded,names.codes.settled,attemptScope,selectionKey,pendingKey]);
  function requestPhase(phase) {
    if(!configuring || !ready || busy)return;
    const payload={product_id:product.id,product_name:product.name,budget:Number(budget),roi:Number(roi)};
    if(expectedOwner)payload.expected_account_id=expectedOwner;
    payload.phase=phase;
    if(phase==='apply'){
      if(!line || line.reason)return;
      Object.assign(payload,common,{account_ids:effective,independent_account_ids:line.group.kind==='independent'?line.group.ids:[],expected_account_id:current?.account_id});
    }
    run(phase==='accounts'?'读取官方创编页授权账号…':'填写草稿并核对主页素材…',async ()=>{
      setNote(null);
      if(phase==='accounts')setReports(prev=>Object.fromEntries(Object.entries(prev).filter(([,r])=>r && r.product_id!==product.id)));
      else if(line)setReports(prev=>({...prev,[line.key]:null}));
      if(phase==='accounts')setCatalog(prev=>({...prev,[product.id]:null}));
      const result=await call('prepare_qianchuan_form',payload);
      if (!result?.ok) throw bridgeError(result,'无法操作当前创编草稿。');
      let data=result.data;
      if(!caption[data?.stage]) throw Error('官方页面状态未能确认，请查看诊断并重新核对该款。');
      if(phase && data.product_id!==product.id && !(data.stage==='manual' && !data.product_id)) throw Error('当前草稿商品 ID 未能核对，请重新选择商品并读取。');
      if(phase==='apply' && data.stage==='filled' && data.plan_name!==line.name)
        data={...data,stage:'manual',message:'千川回读的计划名与该商品预览不一致，请核对货号与命名格式，再重新应用本款设置。'};
      setNote({id:product.id,signature:phase==='apply'?signatureFor(line):null,...data});
      if(phase==='accounts' && expectedOwner && data.stage==='accounts' && data.account_id!==expectedOwner)throw Error('回读的网页登录账户与当前投放账户不一致，请重新核对账户。');
      if(phase==='accounts' && data.stage==='accounts' && Array.isArray(data.accounts)) {
        setCatalog(prev=>({...prev,[product.id]:{...data,expires_at:Date.now()/1000+86400}}));
      }
      if(phase==='apply') {
        setReports(prev=>({...prev,[line.key]:{product_id:product.id,signature:signatureFor(line),data}}));
        onDraft?.();
      }
    });
  }
  const commonNames=accountIds.map(id=>knownAccounts.get(id) || id).join('、');
  const canReview=!!(rows.length && accountIds.length && roster.owner && valid && publishable>0 && !busy && !jobReading);
  const preparationMessage=!accountIds.length?'请先勾选投放抖音号。':jobReading?'正在核实本批抖音号，完成后即可继续。':
    !valid?'请填写日预算和综合营销 ROI。':!roster.owner?'先核实本批抖音号的可投资格。':!names.codes.settled?'正在读取货号并生成计划名称。':
    !publishable?'当前没有可准备的计划，请展开选号或命名明细查看原因。':
    '可准备 '+publishable+' 条计划'+(lines.length>publishable?'，另有 '+(lines.length-publishable)+' 条暂缓':'')+'。下一步只核对，不会发布。';
  const [purpose,setPurpose]=useState('batch_create');
  const [draftStatus,setDraftStatus]=useState(null),[draftBusy,setDraftBusy]=useState(false);
  const draftRequest=useRef(0);
  React.useLayoutEffect(()=>{
    setDraftBusy(false);setDraftStatus(null);
    return ()=>{draftRequest.current++;};
  },[expectedOwner,sessionOwner,purpose,active,configuring,step]);
  async function handleDraft(save){
    const revision=++draftRequest.current;
    const payload={advertiser_id:expectedOwner,purpose};
    if(save)payload.form={product_ids:rows.map(p=>p.id),...(budget && {budget}),...(roi && {roi}),
      include_videos:includeVideos,pause_when_empty:pauseWhenEmpty};
    setDraftBusy(true);setDraftStatus(null);
    try{
      const reply=await call('qianchuan_workbench_batch',save?'save_draft':'restore_draft',payload);
      if(revision!==draftRequest.current || checkedReply(reply,'未收到有效的草稿响应。')===staleReply)return;
      if(!save){
        const form=reply.data?.form;
        if(!Array.isArray(form?.product_ids) || !form.product_ids.length)throw Error('草稿商品清单不完整。');
        onRestoreProducts(form.product_ids);
        setBudget(form.budget ?? '');setRoi(form.roi ?? '');
        setInclude(form.include_videos ?? true);setPause(form.pause_when_empty ?? false);
      }
      setDraftStatus({message:save?'草稿已保存。':'已恢复草稿，请核对表单。'});
    }catch(error){
      if(revision===draftRequest.current)setDraftStatus({error:true,message:error.message});
    }finally{
      if(revision===draftRequest.current)setDraftBusy(false);
    }
  }
  const settings=<>
    <div className="qc-prepare-heading"><div><h2>设置投放条件</h2><p className="qc-help">核实投放账号，填写本批预算和 ROI。</p></div><span className="qc-tag">已选 {rows.length} 款</span></div>
    <div className="qc-controls">
      <label>草稿用途<select value={purpose} disabled={draftBusy} onChange={e=>setPurpose(e.target.value)}>
        <option value="batch_create">批量建计划</option><option value="gap_fill">查漏补建</option></select></label>
      <button type="button" disabled={!hasWeb || busy || draftBusy || !rows.length} onClick={()=>handleDraft(true)}>保存草稿</button>
      <button type="button" disabled={!hasWeb || busy || draftBusy} onClick={()=>handleDraft(false)}>恢复草稿</button>
      {draftStatus && <span role={draftStatus.error?'alert':'status'}>{draftStatus.message}</span>}
    </div>
    {showSource && !rows.length && <QianchuanPlanGrouping accounts={source?.authors} independentIds={independentIds} onChange={onIndependent} disabled={busy || reading}/>}
    {showSource && (rows.length?<details className="qc-batch-fold qc-prepare-source"><summary>商品来源与查漏结果</summary>
      <BatchSource source={source} busy={busy || reading} rosterBusy={jobReading} active={active} goScan={goScan} login={login} onConnect={onConnect}
        onReadCatalog={onReadCatalog} onImportCatalog={onImportCatalog} onAuthors={onAuthors} reuse={reuse}/></details>:
      <BatchSource source={source} busy={busy || reading} rosterBusy={jobReading} active={active} goScan={goScan} login={login} onConnect={onConnect}
        onReadCatalog={onReadCatalog} onImportCatalog={onImportCatalog} onAuthors={onAuthors} reuse={reuse}/>)}
    {!rows.length ? !showSource && <p className="qc-help qc-summary">本次手动选择没有可准备的商品。 <button onClick={goScan}>选择商品</button></p>
    : <fieldset className="qc-fieldset" disabled={busy}>
      {lookupAuthors && <p className="qc-help qc-summary">{showSource?'已带入':'从查漏结果带入'} {rows.length} 款商品。{commonNames && '本批投放号为 '+commonNames+'。'}</p>}
      <QianchuanBatchRoster roster={roster} selection={accountIds} authors={lookupAuthors} choose={choose} ready={rosterReady} queue={queue}
        job={liveJob} busy={jobReading} local={local} readMode={readMode} channel={channel} fixedChannel={fixedChannel} hasWeb={hasWeb} hasApi={!fixedChannel && hasApi} onChannel={chooseChannel} login={login}
        message={jobState.errorOwner===expectedOwner?jobState.message:''} diagnostic={jobState.diagnostic}
        onRead={manualRead} onStop={()=>{markAttempted(liveJob.rows.map(r=>r.product_id));jobState.act('cancel',{job_id:liveJob.job_id,advertiser_id:expectedOwner});}}/>
      <QianchuanPlanGrouping accounts={accountIds.map(id=>({id,name:knownAccounts.get(id) || id}))} independentIds={separate} onChange={onIndependent} disabled={jobReading}/>
      <div id="qc-campaign-settings" className="qc-step-title"><span>2</span><h2>填写预算与 ROI</h2></div>
      <div className="qc-controls">
        <label>共用日预算（元）<input type="number" min="0" step="any" value={budget} onChange={e=>setBudget(e.target.value)}/></label>
        <label>共用综合营销 ROI<input type="number" min="0" step="any" value={roi} onChange={e=>setRoi(e.target.value)}/></label>
      </div>
      <details className="qc-batch-fold"><summary>优惠券、创意与达人设置</summary>
      <div className="qc-feature-controls">{features.map(([key,label])=><fieldset key={key} disabled={!preferencesReady}><legend>{label}</legend>
        {choices.map(([value,option])=><label key={value}><input type="radio" name={'qc-setting-'+key} checked={preferencesReady && switches[key]===value} onChange={()=>chooseSwitch(key,value)}/>{option}</label>)}</fieldset>)}</div>
      <p className="qc-help qc-summary" role="status">{!preferencesReady?'等待读取本批投放户的三项设置。':!expectedOwner?'选定投放户后，工具箱会记住这三项选择。':campaignPreferences.saving?'正在保存本户的选择…':'这三项选择按投放户自动保存。'}选择「沿用官方」会使用各款表单的原值。</p>
      {preferencesReady && expectedOwner && campaignPreferences.error && <p className="qc-alert" role="alert">本次选择未能保存。{campaignPreferences.error} <button type="button" onClick={campaignPreferences.retry}>重试保存</button></p>}
      <label className="qc-check"><input type="checkbox" checked={autoAccounts} onChange={event=>setAutoAccounts(event.target.checked)}/>联盟合作达人自动投（达人联投）</label>
      {autoAccounts && <p className="qc-alert">开启后，投放可能扩展到所选抖音号以外。{pauseWhenEmpty?'无视频规则按手动勾选的号核对。':''}</p>}
      </details>
      <details className="qc-batch-fold"><summary>计划命名与货号 <small>{names.template}</small></summary><QianchuanNames rows={plannedRows} names={names} planLines={lines}/></details>
      <details className="qc-batch-fold"><summary>主页视频与发布后暂停</summary>
      <label className="qc-check"><input type="checkbox" checked={includeVideos} onChange={e=>setInclude(e.target.checked)}/>一键匹配并添加所选号下本商品的主页视频</label>
      {includeVideos && <p className="qc-help">仅添加能在官方素材页核实的作品。回执显示待核对时，请查看具体商品和账号，重新读取可用作品。</p>}
      <label className="qc-check"><input type="checkbox" checked={pauseWhenEmpty} onChange={e=>setPause(e.target.checked)}/>所有选号都确认无可选视频时，发布后核对并暂停新计划</label>
      </details>
      <details className="qc-batch-fold qc-single"><summary>单款草稿检查</summary>
      <p className="qc-help">此入口在专用会话里检查一款草稿，回读结果显示在这里。要正式创建，请在下方预览并确认发布。</p>
      <div className="qc-controls"><label>当前待填写商品<select aria-label="当前待填写商品" value={product.id} onChange={e=>focus(e.target.value)}>
        {rows.map(row=><option key={row.id} value={row.id}>{row.name || row.id} · {row.id}</option>)}</select></label>
        <button disabled={!ready || jobReading} onClick={()=>requestPhase('accounts')}>读取本款可选抖音号</button>
        <button disabled={index+1>=rows.length} onClick={()=>focus(rows[index+1].id)}>下一款</button>
      </div>
      {thisLines.length>1 && <label>要检查的计划<select value={line?.key || ''} onChange={e=>setDraftGroup(e.target.value)}>
        {thisLines.map(l=><option value={l.key} key={l.key}>{l.name || '待命名'} · {l.group.ids.join('、')}</option>)}</select></label>}
      <p className="qc-help qc-summary">达人联投默认关闭。应用草稿时，工具会关闭「智能防停投」以执行填写的日预算。读取完成后，可在这里核对该款账号、素材及设置。</p>
      {current && manualCatalog[product.id] && <div className="qc-draft-choice"><div className="qc-row"><strong>本款授权抖音号</strong>
        {!lookupAuthors && <button disabled={!eligible.length} onClick={()=>choose(eligible.every(a=>accountIds.includes(a.id))?accountIds.filter(id=>!eligible.some(a=>a.id===id)):[...new Set([...accountIds,...eligible.map(a=>a.id)])])}>
          {eligible.length>0 && eligible.every(a=>accountIds.includes(a.id))?'取消本款全选':'全选本款可用号'}</button>}</div>
        {!thisRow?.complete && <p className="qc-help">本款候选名单尚未读全，可在整批选号中重试。</p>}
        {accounts.map((a,i)=><label className="qc-check" key={a.id+'-'+i}><input type="checkbox" disabled={!eligible.some(b=>b.id===a.id) || (lookupAuthors && !lookupAuthors.some(b=>b.id===a.id))}
          checked={accountIds.includes(a.id)} onChange={()=>choose(accountIds.includes(a.id)?accountIds.filter(id=>id!==a.id):[...accountIds,a.id])}/>
          <span>{a.name || a.id} <small>{a.id}</small></span>{a.mall && <span className="qc-tag">可投商城</span>}{a.eligible!==true && <small>{a.reason || (a.eligible===false?'本款不可选':'可投资格待核实')}</small>}</label>)}
        {!accounts.length && <p>本款没有读到候选号。</p>}
      </div>}
      {accountIds.length>0 && <p className="qc-help qc-summary">整批选号　{commonNames}</p>}
      {!!thisRow?.issues.length && <div className="qc-alert">{thisRow.issues.map(issue=><small key={issue.id}>{issue.id} · {issue.reason}</small>)}</div>}
      <div className="qc-controls"><button className="qc-primary" disabled={!ready || jobReading || !valid || !roster.owner || thisRow?.previewOnly || !line || !!line.reason} onClick={()=>requestPhase('apply')}>应用整批设置到本款草稿</button>

      </div>
      {note?.id===product.id && (!note.signature || note.signature===signatureFor(line)) && <div className="qc-alert" role="status"><strong>{caption[note.stage]}</strong>　{note.message}<Diagnostic info={note.diagnostic}/>
        {!!note.filled?.length && <p>已填字段　{note.filled.join('、')}</p>}
        {note.settings && <p>官方回读　{readback(note.settings)}</p>}{note.plan_name && <p>计划名回读　{note.plan_name}</p>}</div>}
      {!!videoResults.length && <div className="qc-scroll"><table><thead><tr><th>抖音号</th><th>可选主页视频</th><th>已加入</th><th>匹配结果</th></tr></thead><tbody>
        {videoResults.map((m,i)=><tr key={i}><td>{knownAccounts.get(m.account_id)||m.account_id}</td><td>{m.count??'待核对'}</td><td>{m.added??'待核对'}</td><td>{videoStatus[m.status] || m.status || '待核对'}{m.message && <small>{m.message}</small>}</td></tr>)}
      </tbody></table></div>}
      </details>
      <div className="qc-prepare-navigation">
        <button type="button" disabled={busy || jobReading} onClick={goScan}>上一步：选择商品</button>
        <div><p className="qc-help" role="status">{preparationMessage}</p>
          <button type="button" className="qc-primary" disabled={!canReview} onClick={()=>changeStep('review')}>下一步：核对并发布</button></div>
      </div>
    </fieldset>}</>;
  const review=<>
    <div className="qc-prepare-heading"><div><h2>核对并发布</h2><p className="qc-help">确认本批商品、账号和设置，再开始创建。</p></div>
      <button type="button" disabled={busy} onClick={()=>changeStep('settings')}>上一步：修改设置</button></div>
    <dl className="qc-prepare-review" aria-label="本次创建摘要">
      <div><dt>执行通道</dt><dd>千川网页登录</dd></div>
      <div><dt>投放户</dt><dd>{expectedOwner || '尚未连接'}</dd></div>
      <div><dt>商品范围</dt><dd>{rows.length} 款商品 · 可准备 {publishable} 条计划</dd></div>
      <div><dt>投放抖音号</dt><dd>{commonNames || '尚未选择'}</dd></div>
      <div><dt>每条日预算</dt><dd>{valid?'¥'+Number(budget).toLocaleString('zh-CN',{maximumFractionDigits:2}):'待填写'}</dd></div>
      <div><dt>综合营销 ROI</dt><dd>{Number(roi)>0?roi:'待填写'}</dd></div>
      <div><dt>起始日预算合计</dt><dd>{valid?'¥'+(publishable*Number(budget)).toLocaleString('zh-CN',{maximumFractionDigits:2}):'待填写'}</dd></div>
      <div><dt>计划分组</dt><dd>{separate.length?separate.map(id=>knownAccounts.get(id) || id).join('、')+' 单独建，其余所选号合建':'所选号合建'}</dd></div>
    </dl>
    <p className="qc-prepare-review-settings">{features.map(([k,label])=>label+explain(switches[k])).join(' · ')} · 达人联投{autoAccounts?'开启':'关闭'} · {includeVideos?'匹配主页视频':'不添加主页视频'} · {pauseWhenEmpty?'全部无视频时发布后暂停':'全部无视频时保留计划'}</p>
    {lines.length>publishable && <p className="qc-alert" role="status">有 {lines.length-publishable} 条因选号或命名尚未核实而暂缓。下方明细可以查看原因，本次只准备可用计划。</p>}
    {(!valid || !publishable || !accountIds.length || jobReading) && <p className="qc-alert" role="status">{preparationMessage} <button type="button" disabled={busy} onClick={()=>changeStep('settings')}>返回修改设置</button></p>}
    <p className="qc-help">尚未发布。点击「开始批量建计划」会按本页范围和预算正式创建，可能产生投放费用。也可以先查看整批预览。</p>
      <div ref={setPreviewHost}/>
      <details className="qc-batch-fold" open={showBatch} onToggle={e=>setShowBatch(e.currentTarget.open)}><summary>查看计划、素材与草稿明细 <small>{lines.length} 条</small></summary>
      {showBatch && <div className="qc-batch">
        <p className="qc-help qc-summary">每条 ¥{budget} / 日 · 综合营销 ROI {roi} · 所选 {accountIds.length} 个号 · 达人联投请求{autoAccounts?'开启':'关闭'} · {features.map(([k,label])=>label+explain(switches[k])).join(' · ')}。确认发布的条数以整批预览为准。触发无视频规则后，可在回执区核对暂停结果。</p>
        <div className="qc-scroll"><table><thead><tr><th>商品</th><th>计划名称</th><th>本条抖音号</th><th>可选 / 已加视频</th><th>草稿核对结果</th></tr></thead><tbody>
          {lines.map(l=>{const detail=draftSummary(currentReport(l),l.group.ids,options);return <tr key={l.key}><td>{l.row.name || l.row.id}<small>{l.row.id}</small></td>
            <td>{l.name || '待命名'}</td><td>{l.group.ids.map(id=>knownAccounts.get(id)||id).join('、')}</td><td>{detail.available??'待核对'} / {detail.added??'待核对'}</td><td>{l.reason || detail.status}</td></tr>;})}
        </tbody></table></div></div>}</details>

    </>;
  return <section className={configuring?'qc-card qc-prepare qc-prepare-wizard':'qc-prepare qc-prepare-saved'} aria-label="建计划准备" data-preparation-step={configuring?step:undefined}>
    {configuring && (step==='settings'?settings:review)}
    <QianchuanWebBatch requiredOwner={expectedOwner} visible={configuring && step==='review' && rows.length>0} showUnstartedPreview={viewingSavedBatch || configuring && step==='review'} active={active} localReady={localReady} readReady={rosterReady} ready={hasWeb} webOwner={sessionOwner} login={login} progressHost={progressHost} previewHost={previewHost} busy={busy} run={run} call={call} onDraft={onDraft}
      productIds={plannedRows.map(p=>p.id)} common={common} productAccounts={Object.fromEntries(plannedRows.map(r=>[r.id,r.effective]))}
      accountNames={knownAccounts} productNames={new Map([...(catalogProducts || []),...rows].filter(p=>p.name).map(p=>[p.id,p.name]))}
      taskFocus={taskFocus} taskHost={taskHost} onSelectTask={onSelectTask} onTaskWorking={onTaskWorking} onTaskLock={onTaskLock} onConnect={onConnect}
      initialTargets={lines.filter(l=>!l.reason).map(({row,group,name})=>({product_id:row.id,account_ids:group.effective,plan_name:name}))}
      valid={valid && !jobReading && publishable>0} accountId={roster.owner}/>
  </section>;
}
