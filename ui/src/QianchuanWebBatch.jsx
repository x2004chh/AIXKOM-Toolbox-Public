import {bridgeError,Diagnostic} from './QianchuanDiagnostic';
import React,{useCallback,useEffect,useId,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {actionProgress,batchConsentScope,batchLastStop,batchProgress,batchPublishPayload,batchRemainingTarget,batchRowId,batchRunSelection,batchTasks as tasks,checkedBatch,checkedRegroup,initialPublishSelection,rowSelection} from './qianchuanWebBatchProgress';
import QianchuanPlanGrouping from './QianchuanPlanGrouping';
import QianchuanTaskArchive from './QianchuanTaskArchive';
import QianchuanTaskGuidance from './QianchuanTaskGuidance';
import QianchuanActionHistory,{ActionInfo} from './QianchuanActionHistory';

const labels={pending:'尚未提交',ready:'尚未提交',needs_draft:'草稿待处理，尚未提交',sending:'已登记提交，待核对回执',submitted:'已提交，等待核对',
  unknown:'提交结果待核对',published:'已核实发布',published_pause_pending:'已发布，待核实暂停',skipped:'已跳过',product_failed:'本款失败，已跳过',review:'需人工核对',failed:'未完成',paused:'暂停已确认'};
const publishes=kind=>['start','publish','publish_remaining','resume','retry_failed','resolve_conflicts'].includes(kind);
const money=value=>Number.isFinite(Number(value)) && value!==null && value!==''?Number(value).toLocaleString('zh-CN',{maximumFractionDigits:2}):'待核对';
const tri=value=>typeof value==='boolean'?(value?'开启':'关闭'):'沿用各款官方表单';
const runScopes={remaining:'全部未发布',queue:'尚未提交',failed:'仅重试失败',retry_failed:'仅重试失败',conflicts:'已跳过的投放互斥'};

function RunRecord({batch,conflicts}){
  const record=batch.last_run;
  if(!record?.run_id || record.account_id!==batch.account_id || !Array.isArray(record.item_ids) ||
    !runScopes[record.scope] || typeof record.accept_delivery_conflicts!=='boolean')return null;
  const selected=new Set(record.item_ids);
  if(selected.size!==record.item_ids.length || !selected.size || ![...selected].every(id=>typeof id==='string'))return null;
  const attempted=batch.rows.filter(r=>selected.has(batchRowId(r)) && r.last_attempt?.run_id===record.run_id).length;
  const outside=conflicts.filter(r=>!selected.has(batchRowId(r))).length;
  return <div className="qc-run-record" aria-label="最近执行记录"><strong>{record.finished_at?'最近一次执行':'本次执行'}</strong>
    <span>{runScopes[record.scope]} · 选定 {selected.size} 条，已实际处理 {attempted} 条 · 互斥直接发布{record.accept_delivery_conflicts?'开启':'关闭'}</span>
    {outside>0 && <small>另有 {outside} 条投放互斥未纳入这次范围。</small>}</div>;
}

function stopItemLabel(row,naming) {
  const known=naming?.products?.find(p=>p.id===row.product_id && !p.product_code_issue)?.product_code;
  const code=row.product_code || known;
  if(code)return '货号 '+code;
  // Older batches saved the rendered plan name. Only extract the standard style-and-date format.
  const standard=/^([A-Za-z0-9][A-Za-z0-9._/-]*) \d{2}\.\d{2}\.\d{2}(?: \d+号)?(?: @.+)?$/.exec(row.plan_name || '');
  return standard?'货号 '+standard[1]:row.plan_name?'计划 '+row.plan_name:'商品 ID '+row.product_id;
}

function ConflictToggle({label,checked,disabled,onChange,scope='本次',whenOff}) {
  const [hover,setHover]=useState(false),[pinned,setPinned]=useState(false);
  const help=useRef(null),id=useId(),open=hover || pinned;
  useEffect(()=>{
    if(!open)return;
    function close(){setHover(false);setPinned(false);}
    const outside=event=>{if(!help.current?.contains(event.target))close();};
    const escape=event=>{if(event.key==='Escape')close();};
    document.addEventListener('pointerdown',outside);
    document.addEventListener('keydown',escape);
    return ()=>{document.removeEventListener('pointerdown',outside);document.removeEventListener('keydown',escape);};
  },[open]);
  return <div className="qc-conflict-toggle">
    <label className="qc-toggle-label">
      <input type="checkbox" aria-label={label} aria-describedby={id} checked={checked} disabled={disabled} onChange={e=>onChange(e.target.checked)}/>
      <span className="qc-toggle-track" aria-hidden="true"/><span>{label}</span><span className="qc-toggle-value" aria-hidden="true">{checked?'开':'关'}</span>
    </label>
    <span className="qc-risk-help" ref={help} onPointerEnter={e=>{if(e.pointerType!=='touch')setHover(true);}}
      onPointerLeave={()=>setHover(false)} onBlur={e=>{if(!e.currentTarget.contains(e.relatedTarget)){setHover(false);setPinned(false);}}}>
      <button type="button" aria-label={scope+'投放互斥风险说明'} aria-controls={id} aria-expanded={open}
        onClick={()=>{if(pinned){setHover(false);setPinned(false);}else setPinned(true);}}>?</button>
      <span id={id} role="tooltip" className="qc-risk-popover" hidden={!open}>
        开启后，千川可删除{scope}商品和所选抖音号的冲突全域计划，并终止相关小店随心推订单。订单终止后不可恢复。{whenOff}
      </span>
    </span>
  </div>;
}

function BatchIssue({title,message,children}) {
  const detail=useRef(null);
  const timeout=useRef(null);
  useEffect(()=>()=>clearTimeout(timeout.current),[]);
  return <aside className="qc-batch-stop" aria-label={title}>
    <details ref={detail} onToggle={event=>{
      clearTimeout(timeout.current);
      if(event.currentTarget.open)timeout.current=setTimeout(()=>{if(detail.current)detail.current.open=false;},12000);
    }}>
      <summary title={message}><strong>{title}</strong><span>{message}</span></summary>
      <p>{message}</p>
    </details>
    {children}
  </aside>;
}

export default function QianchuanWebBatch({visible,active=true,ready,localReady=ready,readReady=ready,busy,run,call,onDraft,productIds,common,productAccounts,valid,accountId,requiredOwner,webOwner,login,progressHost,previewHost,accountNames,productNames,initialTargets=[],showUnstartedPreview=true,
  taskFocus,taskHost,onSelectTask,onTaskWorking,onTaskLock,onConnect}) {
  const [record,setRecord]=useState(null),[signature,setSignature]=useState('');
  const owner=requiredOwner || accountId || '';
  const viewKey=owner+'|'+(taskFocus?.revision ?? '');
  const intent=useRef(taskFocus);intent.current=taskFocus;
  const setBatch=useCallback(value=>setRecord({viewKey,value}),[viewKey]);
  const batch=record?.viewKey===viewKey && owner && record.value?.account_id===owner &&
    (!taskFocus?.id || record.value.batch_id===taskFocus.id)?record.value:null;
  const sequence=useRef(0),scope=useRef(0),ownerRef=useRef(owner),operation=useRef(null);
  ownerRef.current=owner;
  const [checked,setChecked]=useState('');
  const receiptBox=useRef(null);
  const progressId=useId();
  const [syncNeeded,setSyncNeeded]=useState(false),[queried,setQueried]=useState(false);
  const [actionKind,setActionKind]=useState(''),[readError,setReadError]=useState('');
  const [filter,setFilter]=useState('auto'),[refreshing,setRefreshing]=useState(false);
  const [runChoice,setRunChoice]=useState(null);
  const [conflictGrant,setConflictGrant]=useState('');
  const [initialGrant,setInitialGrant]=useState('');
  const [operationError,setOperationError]=useState('');
  const [conflictChoice,setConflictChoice]=useState('');
  const [groupEdit,setGroupEdit]=useState(null);
  const input={product_ids:productIds,advertiser_id:accountId,...common,product_accounts:productAccounts};
  const current=JSON.stringify(input);
  const initialScope=JSON.stringify([current,initialTargets]);
  const initialAccepted=initialGrant===initialScope;
  const rows=batch?.rows || [];
  const productCount=new Set(rows.map(r=>r.product_id)).size;
  const split=!!batch?.independent_account_ids?.length || productCount<rows.length;
  const unit=split?'条':'款';
  const progress=batchProgress(batch),conflictSet=new Set(progress.conflicts);
  const isDeliveryConflict=row=>conflictSet.has(row);
  const editable=rows.filter(r=>!r.blocked_by_receipt && !isDeliveryConflict(r) && (r.regroupable ?? (!r.has_submission_evidence && !r.plan_id &&
    (['pending','ready','needs_draft','product_failed','failed','review'].includes(r.status) || !!r.recheck_kind))));
  const canRegroup=batch?.account_ids?.length>0 && Array.isArray(batch.independent_account_ids) && rows.every(r=>r.item_id) && editable.length>0;
  const editKey=canRegroup?JSON.stringify([owner,batch.batch_id,batch.independent_account_ids,rows.map(r=>[r.item_id,r.status,r.has_submission_evidence,r.plan_id,r.blocked_by_receipt])]):'';
  const edit=groupEdit?.key===editKey?groupEdit:null;
  const dirty=!!edit && JSON.stringify(edit.ids)!==JSON.stringify(batch?.independent_account_ids);
  const editableFailures=editable.filter(r=>r.status==='product_failed').length;
  const planDelta=edit?.proposal?edit.proposal.rows.length-rows.length:0;
  function changeGroups(ids){setConflictGrant('');setGroupEdit({key:editKey,ids,proposal:null});}
  const otherBatches=(batch?.recent_batches || []).filter(item=>item.batch_id && item.batch_id!==batch?.batch_id && item.account_id===owner);
  const hasReceipts=progress.receipts.length>0;
  const activity=batch?.activity;
  const working=!!actionKind || !!activity;
  const loadingTask=active && !!taskFocus?.id && !batch;
  const frozen=taskFocus?.mode==='saved';
  const archived=!!(batch?.archived || batch?.pause_requested);
  useEffect(()=>{onTaskWorking?.(working || loadingTask);return ()=>{if(working || loadingTask)onTaskWorking?.(false);};},[working,loadingTask,onTaskWorking]);
  const needsStatus=syncNeeded || !!readError || progress.inconsistent;
  const waiting=working || archived || needsStatus || (hasReceipts && !progress.isolated);
  const filters={all:rows,receipts:progress.receipts,unsubmitted:progress.unsubmitted,blocked:progress.blocked,published:progress.published,
    skipped:progress.skipped,conflicts:progress.conflicts,failed:progress.failed,deferred:progress.deferred,held:progress.held};
  const group=filter==='auto'?(working?'all':hasReceipts?(progress.isolated?'all':'receipts'):progress.blocked.length?'blocked':'all'):filter;
  const shown=filters[group] || rows;
  const count=batch?.publishable_count;
  const dailyBudget=batch?.daily_budget_total;
  const validCost=Number.isInteger(count) && count>0 && Number.isFinite(Number(dailyBudget)) && Number(dailyBudget)>0;
  const retryCount=progress.availableFailed.length,retryBudget=batch?.retry_daily_budget_total;
  const retryReady=batch?.can_retry_failed===true && retryCount>0 && Number.isFinite(Number(retryBudget)) && Number(retryBudget)>0;
  const fresh=Boolean(signature && current===signature);
  const choiceKey=JSON.stringify([owner,batch?.batch_id]);
  const supportsRemaining=typeof batch?.can_publish_remaining==='boolean';
  const choice=runChoice?.key===choiceKey?runChoice:{key:choiceKey,target:supportsRemaining?'remaining':'queue',mode:'all',quantity:'',ids:[]};
  function chooseRun(values){setConflictGrant('');setRunChoice({...choice,...values});}
  const regularAction=batch?.can_resume===true?'resume':batch?.can_publish===true && (frozen || fresh || !signature)?'publish':'';
  const conflictReady=batch?.can_resolve_conflicts===true && progress.availableConflicts.length>0;
  const remaining=batchRemainingTarget(batch,progress,false),withConflicts=batchRemainingTarget(batch,progress,true);
  const originalChanged=!frozen && batch?.can_publish && signature && !fresh;
  const targets=[
    {id:'remaining',action:batch?.can_publish_remaining===true && !originalChanged?'publish_remaining':'',...remaining,label:'全部未发布'},
    {id:'queue',action:regularAction,rows:progress.queue,total:dailyBudget,label:'尚未提交'},
    {id:'failed',action:retryReady?'retry_failed':'',rows:progress.availableFailed,total:retryBudget,label:'仅重试失败'},
    {id:'conflicts',action:conflictReady?'resolve_conflicts':'',rows:progress.availableConflicts,total:batch?.conflict_daily_budget_total,label:'已跳过的投放互斥'}
  ].filter(t=>t.action);
  const runTarget=targets.find(t=>t.id===choice.target);
  const spendKind=runTarget?.action;
  const includingConflicts=spendKind==='publish_remaining'?withConflicts:runTarget;
  const acceptedSelection=batchRunSelection(includingConflicts?.rows || [],batch?.budget,includingConflicts?.total,choice.mode,choice.quantity,choice.ids);
  const conflictRow=progress.availableConflicts.find(row=>batchRowId(row)===conflictChoice);
  const singleConflict=batchRunSelection(progress.availableConflicts,batch?.budget,batch?.conflict_daily_budget_total,'selected','',conflictRow?[conflictChoice]:[]);
  const mainScope=batchConsentScope(batch,spendKind,acceptedSelection);
  const singleScope=batchConsentScope(batch,'resolve_conflicts',singleConflict);
  const mainAccepted=!!mainScope && conflictGrant==='main'+mainScope;
  const singleAccepted=!!singleScope && conflictGrant==='single'+singleScope;
  const runRows=mainAccepted?includingConflicts.rows:runTarget?.rows || [];
  const selection=mainAccepted?acceptedSelection:batchRunSelection(runRows,batch?.budget,runTarget?.total,choice.mode,choice.quantity,choice.ids);
  useEffect(()=>{setConflictGrant('');},[mainScope,singleScope,active,ready]);
  useEffect(()=>{setInitialGrant('');},[initialScope,active,ready]);
  useEffect(()=>{setConflictChoice('');},[owner,batch?.batch_id,active]);
  const issues=new Map();
  const recheckRows=rows.filter(r=>r.recheck_kind && !r.blocked_by_receipt);
  const needAccounts=recheckRows.filter(r=>r.recheck_kind==='accounts').length;
  const needPlans=recheckRows.filter(r=>r.recheck_kind==='coverage').length;
  for(const row of recheckRows){
    const why=row.diagnostic?.reason || row.message;
    issues.set(why,(issues.get(why) || 0)+1);
  }
  useEffect(()=>{
    setSignature('');setChecked('');setReadError('');setGroupEdit(null);
    setSyncNeeded(false);setFilter('auto');setActionKind('');setQueried(false);setOperationError('');setRunChoice(null);setConflictGrant('');setInitialGrant('');
    return ()=>{scope.current++;sequence.current++;operation.current?.finish(null);operation.current=null;};
  },[viewKey]);
  const readLocal=useCallback(async(id,select=false)=>{
    if(!owner || !localReady)return;
    if(!id && intent.current){id=intent.current.id;if(!id)return;}
    const stamp=++sequence.current,epoch=scope.current;
    const valid=()=>scope.current===epoch && ownerRef.current===owner && sequence.current===stamp;
    try {
      const reply=await call('qianchuan_workbench_batch','status',{advertiser_id:owner,...(id?{batch_id:id}:{})});
      if(!valid())return;
      if(!reply?.ok)throw bridgeError(reply,'暂时无法读取本机的批次进度。');
      const data=checkedBatch(reply.data,owner,id);
      const op=operation.current;
      if(op?.kind==='start' && op.id && op.id!==data.batch_id)return;
      if(select){setSignature('');setChecked('');setFilter('auto');setGroupEdit(null);setRunChoice(null);}
      setBatch(data.batch_id?data:null);setQueried(true);setReadError('');setSyncNeeded(false);
      if(op?.id && op.id===data.batch_id && publishes(op.kind)){
        if(data.activity)op.observed=true;
        else if(op.observed && data.started && !batchProgress(data).inconsistent)op.finish(data);
      }
      return data;
    }catch(err){if(valid())setReadError(err.message);}
  },[owner,localReady,call,setBatch]);
  const latestBatch=useRef('');
  latestBatch.current=batch?.batch_id || '';
  useEffect(()=>{
    if(active && localReady && owner)void readLocal(intent.current?.id || latestBatch.current);
    return ()=>{sequence.current++;};
  },[active,viewKey,localReady,readLocal]);
  useEffect(()=>{
    if((!active && !intent.current) || !localReady || !owner || !batch?.batch_id || !working)return;
    let polling=true,timer;
    async function poll(){
      await readLocal(batch.batch_id);
      if(polling)timer=setTimeout(poll,1400);
    }
    timer=setTimeout(poll,350);
    return ()=>{polling=false;clearTimeout(timer);};
  },[active,localReady,owner,batch?.batch_id,working,readLocal]);
  async function refresh(id,select=false){
    setConflictGrant('');
    if(select)setConflictChoice('');
    setRefreshing(true);
    try{await readLocal(id,select);}finally{setRefreshing(false);}
  }
  function showProgress(){
    const target=receiptBox.current;
    if(!target?.getClientRects().length)return;
    target.focus({preventScroll:true});
    target.scrollIntoView({block:'start'});
  }
  function action(kind,batchId,affectedRows) {
    const starting=kind==='start';
    const spending=publishes(kind);
    const regroup=kind==='regroup' || kind==='regroup_preview';
    const prioritizing=kind==='prioritize';
    const connected=kind==='skip_conflict' || prioritizing || regroup?localReady:kind==='recheck'?readReady:ready;
    if(busy || working || (archived && kind!=='reconcile') || refreshing || operation.current || !owner || !connected)return;
    if(starting && (!canPreview || owner!==accountId || !initialTargets.length))return;
    if(regroup && (!dirty || !canRegroup || needsStatus || (kind==='regroup' && !edit.proposal)))return;
    if(dirty && !regroup)return;
    if(prioritizing && (waiting || !canPrioritize || batchId!==batch.batch_id || affectedRows?.length!==1 || affectedRows[0]!==pausedRow))return;
    if(kind==='skip_conflict' && (waiting || !conflictRow || affectedRows?.length!==1 || batchRowId(affectedRows[0])!==batchRowId(conflictRow)))return;
    if((kind==='preview' && (!canPreview || !accountId)) ||
      (kind==='reconcile' && (!hasReceipts || !batch?.can_reconcile || needsStatus)))return;
    const separate=kind==='resolve_conflicts' && !!affectedRows;
    const selected=starting?{count:initialTargets.length,amount:initialTargets.length*Number(common.budget)}:separate?singleConflict:selection;
    const publishPayload=spending && !starting?batchPublishPayload(kind,selected,separate?singleAccepted:mainAccepted):null;
    if(spending && !starting && (hasReceipts || progress.held.length) && !publishPayload?.expected_item_ids?.length)return;
    if(spending && !starting && (!publishPayload || waiting || (separate?
      !conflictReady || affectedRows.length!==1 || affectedRows[0]!==conflictRow:
      kind!==spendKind)))return;
    if((kind==='publish' || kind==='resume') && !validCost)return;
    if(!frozen && (kind==='publish' || kind==='publish_remaining') && batch?.can_publish && signature && (!fresh || !valid))return;
    run((prioritizing?'将本款移到队首':tasks[kind])+'…',async()=>{
      const epoch=scope.current;
      const validScope=()=>scope.current===epoch && ownerRef.current===owner;
      sequence.current++;
      setChecked('');setReadError('');setOperationError('');setActionKind(kind);setFilter('auto');
      setConflictGrant('');
      setInitialGrant('');
      if(kind==='preview')setSignature('');
      if(spending){setSignature('');requestAnimationFrame(()=>{if(validScope())showProgress();});}
      const readId=batchId || batch?.batch_id;
      let finish;
      const completed=new Promise(resolve=>{finish=resolve;});
      const op={id:kind==='preview' || starting?'':readId,kind,observed:false,finish,count:selected?.count,amount:selected?.amount};
      operation.current=op;
      const payload=kind==='preview'?input:{advertiser_id:owner,...(readId?{batch_id:readId}:{})};
      if(regroup)Object.assign(payload,{independent_account_ids:edit.ids,expected_item_ids:rows.map(batchRowId)});
      if(kind==='recheck' || kind==='skip_conflict' || prioritizing){
        const targets=affectedRows || (rows.every(r=>r.item_id)?recheckRows:null);
        if(targets?.length)Object.assign(payload,rowSelection(targets));
      }
      if(spending){
        Object.assign(payload,publishPayload);
        if(kind==='retry_failed' || kind==='resolve_conflicts')setRunChoice(null);
        setConflictChoice('');
      }
      try{
        let send=kind;
        if(starting){
          const preview=await call('qianchuan_workbench_batch','preview',input);
          if(!validScope())return;
          if(!preview?.ok)throw bridgeError(preview,'无法生成本次发布预览。');
          const prepared=checkedBatch(preview.data,owner);
          if(!prepared.batch_id)throw Error('本机未生成可核实的批次。');
          op.id=prepared.batch_id;
          sequence.current++;
          setBatch(prepared);setSignature(current);setQueried(true);
          onSelectTask?.(owner,prepared.batch_id,true);
          const verified=initialPublishSelection(prepared,initialTargets,common.budget,common.roi);
          const approved=batchPublishPayload('publish_remaining',verified,initialAccepted);
          if(!approved)throw Error(verified.error || '本次商品和日预算需要重新核对。');
          send='publish_remaining';
          Object.assign(payload,approved,{batch_id:op.id});
        }
        const result=call('qianchuan_workbench_batch',send,payload).then(reply=>{
          if(!reply?.ok)throw bridgeError(reply,'未收到本次操作的完整结果，请读取本机进度。');
          return regroup?checkedRegroup(reply.data,batch,edit.ids,kind==='regroup'?edit.proposal:null):checkedBatch(reply.data,owner,op.id);
        });
        const data=await Promise.race([result,completed]);
        if(!data || !validScope())return;
        sequence.current++;
        if(prioritizing && (data.last_stop_item_id===pausedRow.item_id ||
          batchProgress(data).queue.find(r=>!r.merchant_excluded)?.item_id!==pausedRow.item_id))
          throw Error('本机尚未确认这款在队首，请刷新本批进度。');
        if(kind==='regroup_preview'){
          setGroupEdit(current=>current===edit?{...edit,proposal:data}:current);
          return;
        }
        setBatch(data);setQueried(true);setSyncNeeded(false);setReadError('');
        if(kind==='regroup'){setGroupEdit(null);setSignature('');setChecked('已保存本批建法，当前有 '+data.publishable_count+' 条计划可确认发布。');}
        if(kind==='recheck')setChecked('复核完成。当前有 '+data.publishable_count+' 条可确认发布，'+data.recheck_count+' 条仍待复核。');
        if(kind==='skip_conflict')setChecked('已跳过这条计划，其余 '+data.publishable_count+' 条待处理。');
        if(prioritizing){setRunChoice(null);setChecked(stopLabel+' 已排到队首，点击「开始发布」后优先处理。');}
        if(kind==='preview'){setSignature(current);onSelectTask?.(owner,data.batch_id,true);requestAnimationFrame(()=>{if(validScope())showProgress();});}
        if(spending || kind==='reconcile')onDraft?.();
      }catch(err){
        if(!validScope())return;
        setOperationError(err.message);
        if(spending || kind==='reconcile' || kind==='regroup' || prioritizing){
          setSyncNeeded(true);
          await readLocal(op.id || readId);
        }
        if(validScope())throw err;
      }finally{
        if(operation.current===op){operation.current=null;setActionKind('');}
      }
    });
  }
  const phase=activity?.phase;
  const liveProduct=activity?.product_id && rows.filter(r=>r.product_id===activity.product_id);
  const currentRow=activity?.item_id?rows.find(r=>r.item_id===activity.item_id && (!activity.product_id || r.product_id===activity.product_id)):liveProduct?.length===1?liveProduct[0]:null;
  const currentAction=actionProgress(phase,currentRow?activity.detail:null,accountNames);
  const planTally=phase==='checking_plans' && Number.isSafeInteger(activity.plans_read) && Number.isSafeInteger(activity.plans_total) &&
    activity.plans_read>=0 && activity.plans_total>=activity.plans_read;
  const retryRound=activity?.retry_round;
  const retryLabel=Number.isInteger(retryRound) && retryRound>0?'第 '+retryRound+' 轮自动重试':'自动重试';
  const phaseName=phase==='retry_wait'?'等待'+retryLabel:phase==='reordering' || actionKind==='prioritize'?'调整本机队列':currentAction.title || tasks[actionKind] || '处理本批商品';
  const currentHeading=currentRow && phaseName===activity?.detail?.label ? phaseName : '正在'+phaseName;
  const waitingForPause=progress.receipts.some(r=>r.status==='published_pause_pending');
  const priorDrafts=progress.queue.filter(r=>r.status==='needs_draft');
  const lastStop=batchLastStop(batch),pausedRow=lastStop?.row;
  const canPrioritize=!!pausedRow?.item_id && pausedRow.status==='needs_draft' && !lastStop.conflict &&
    pausedRow.has_submission_evidence===false && !pausedRow.plan_id && !pausedRow.blocked_by_receipt && !pausedRow.merchant_excluded && !pausedRow.recheck_kind;
  const stopLabel=pausedRow?stopItemLabel(pausedRow,accountId===owner?common?.naming:null):'';
  const stopReason=lastStop?.reason || '';
  const publishedAll=rows.length>0 && progress.published.length===rows.length && !hasReceipts && !needsStatus;
  const firstIssue=progress.receipts[0] || (!working && !lastStop && (priorDrafts[0] || progress.failed[0]));
  const liveIssue=activity?.latest_issue;
  const shownIssue=readError || operationError || (progress.holdMismatch?'商品回执和暂缓清单未能核实，请刷新本批进度。':
    progress.inconsistent?'本机返回的批次数量与商品明细不一致。':
    !!count && !validCost?'本机尚未核实待提交数量或日预算。':
    batch?.can_retry_failed && retryCount>0 && !retryReady?'失败商品的重试预算尚未核实。':
    !working && pausedRow?[stopLabel,stopReason].filter(Boolean).join(' · '):
    liveIssue?.message || (!working && firstIssue?.message ?[firstIssue.plan_name || firstIssue.product_id,firstIssue.message].join(' · '):''));
  function rowMessage(row){
    if(row.blocked_by_receipt)return '同一投放户的这款商品还有待核对的回执，核实后可继续。';
    if(row===currentRow){
      if(phase==='preparing_draft')return '正在核实本款的商品、抖音号和草稿设置。';
      if(phase==='checking_product')return '提交前最后一次核对本商品的已有计划。';
      if(phase==='submitting')return '本款已登记提交，正在等待平台响应。';
      if(phase==='checking_receipt')return '正在核实本款的官方计划 ID。';
    }
    if(batch.started && row.status==='ready' && row.message==='等待商家确认发布。'){
      if(activity)return '已排入本批，等待处理。';
      if(hasReceipts && !progress.isolated)return '本批核实回执后可以继续。';
      return '本款保留在待提交清单中。';
    }
    if(isDeliveryConflict(row))return row===pausedRow?'上次单独处理时暂停 · '+lastStop.reason:row.message || '千川已退出本条的互斥确认。';
    if(batch.started && ['needs_draft','product_failed'].includes(row.status) && row.message && !row.recheck_kind)return '上次尝试 · '+row.message;
    return row.recheck_kind && issues.get(row.diagnostic?.reason || row.message)>1?'见本批待复核原因':row.message || '—';
  }
  const needsWeb=batch && !ready && (hasReceipts || batch.can_publish || batch.can_resume || retryReady || batch.can_resolve_conflicts);
  const activeSubmission=publishes(actionKind);
  const confirmedRun=activeSubmission && operation.current?.id===batch?.batch_id?operation.current:null;
  const atTop=active && progressHost && (batch?.started || activeSubmission || activity || hasReceipts);
  const canReview=batch?.can_recheck && needAccounts+needPlans>0;
  const showSpend=!!spendKind && !waiting && !dirty;
  const canPreview=visible && (!taskFocus || taskFocus.mode==='new') && ready && valid && accountId && !busy && !waiting && !hasReceipts && !dirty;
  const stalePreview=!frozen && batch?.can_publish && signature && !fresh;
  const refreshControl=<button className={needsStatus?'qc-primary':''} disabled={refreshing || !localReady || !owner}
    onClick={()=>refresh(batch?.batch_id)}>{refreshing?'正在读取本机进度…':batch?.batch_id?'刷新本批进度':'查看最近批次进度'}</button>;
  const reviewControl=<button className={showSpend?'':'qc-primary'} disabled={busy || waiting || dirty || !readReady}
    onClick={()=>action('recheck')}>只读复核 {needAccounts+needPlans} {unit}</button>;
  const showTargets=!waiting && !dirty && (targets.length>1 || (targets.length===1 && !spendKind));
  const selectedIds=new Set(selection.payload?.expected_item_ids || selection.payload?.expected_product_ids || []);
  const countSelected=items=>items.filter(row=>selectedIds.has(batchRowId(row))).length;
  const remainingConflicts=progress.availableConflicts.filter(row=>row.merchant_excluded!==true).length;
  const available=mainAccepted && spendKind==='publish_remaining'?withConflicts:remaining;
  const continuable=batch?.can_publish_remaining===true && available.total!==null && !needsStatus && !originalChanged?available.rows.length:0;
  const hasHeld=progress.held.length>0;
  const receiptNotice=hasReceipts?(progress.receipts.length+' '+unit+'待回执已保留，同商品暂缓'+(hasHeld?' '+progress.held.length+' '+unit:'')+'。'):
    (progress.held.length+' '+unit+'与本投放户待回执的计划同商品，暂缓处理。');
  const scopeError=spendKind==='publish_remaining' && !mainAccepted && !runRows.length && remainingConflicts?
    '余下计划均有投放互斥。勾选后可以确认本次发布。':selection.error;
  const reviewReasons=<>{issues.size>0 && <ul>{[...issues].map(([reason,n])=><li key={reason}>{n} 款 · {reason}</li>)}</ul>}</>;
  const startCost=initialTargets.length*Number(common.budget);
  const startControls=<div className="qc-start-controls">
    <div className="qc-controls">
      <button className="qc-primary" disabled={!canPreview || owner!==accountId || !initialTargets.length} onClick={()=>action('start')}
        aria-describedby={progressId+'-initial-cost'}>开始批量建计划</button>
      <button disabled={!canPreview} onClick={()=>action('preview')}>预览整批发布</button>
    </div>
    {!!initialTargets.length && <><small id={progressId+'-initial-cost'}>{initialTargets.length} 条 · 日预算合计 ¥{money(startCost)} · 目标 ROI {common.roi}</small>
      <ConflictToggle label="遇到投放互斥时直接发布" checked={initialAccepted} disabled={!canPreview || owner!==accountId}
        onChange={on=>setInitialGrant(on?initialScope:'')} whenOff="关闭时跳过互斥商品，继续本批。"/></>}
  </div>;
  const panel=<section className={'qc-batch-service'+(atTop?' qc-restored-batch':'')} data-working={working || undefined} aria-label="登录千川整批发布">
    {!batch && visible && !previewHost && startControls}
    {!batch && !visible && (!taskFocus || taskFocus.id) && refreshControl}
    {!batch && visible && !accountId && <p className="qc-help">选好投放抖音号后即可预览。</p>}
    {!batch && (readError || operationError) && <BatchIssue title="最新错误" message={readError || operationError}/>}
    {queried && !readError && !batch?.batch_id && <p className="qc-help">当前没有可查看的发布批次。</p>}
    {!!batch?.batch_id && <div key={batch.batch_id} ref={receiptBox} id={progressId} tabIndex={-1} className="qc-publish-preview">
      <div className="qc-batch-heading">
        <h2>{taskFocus?.mode==='saved' && batch.title?batch.title:'批量建计划'}</h2><small>投放户 {batch.account_id} · 执行通道：千川网页登录</small>
      </div>
      <dl className="qc-batch-metrics" aria-label="当前批次摘要">
        <div><dt>已处理 / 总数</dt><dd>{progress.processed} <span>/ {rows.length} {unit}</span></dd></div>
        <div><dt>{confirmedRun || showSpend && !scopeError?'本次待发日预算合计':'整批日预算合计'}</dt>
          <dd>¥{money(confirmedRun?.amount ?? (showSpend && !scopeError?selection.amount:rows.length*Number(batch.budget)))}</dd></div>
        <div><dt>目标 ROI</dt><dd>{batch.roi ?? '待核对'}</dd></div>
      </dl>
      <RunRecord batch={batch} conflicts={progress.conflicts}/>
      <div className="qc-current-product" aria-label="当前处理的商品">
        <div><small>当前商品</small>
          <strong>{currentRow?(productNames?.get(currentRow.product_id) || currentRow.product_name || currentRow.plan_name || '名称待核对'):'—'}</strong>
          {currentRow && <small>商品 ID {currentRow.product_id}{currentRow.plan_name?' · '+currentRow.plan_name:''}</small>}</div>
        {currentRow && <span>{currentRow.status==='published_pause_pending'?'预期 · 无视频时暂停':
          phase==='checking_receipt'?'预期 · 核对官方回执':'预期 · 建立计划'}</span>}
      </div>
      <div className="qc-publish-state">
        <div className="qc-batch-meter" data-complete={publishedAll || undefined}>
          <strong>已发布 {progress.published.length} / {rows.length} {unit}</strong>
          <progress aria-label="本批已发布进度" max={rows.length} value={progress.published.length}/>
        </div>
        <ul className="qc-publish-counts" aria-label="批次状态计数">
          {[['conflict','互斥',progress.conflicts.length],['failed','失败',progress.failed.length],['skipped','跳过',progress.skipped.length],
            ['receipt','待回执',progress.receipts.length],...(progress.deferred.length?[['retry','待重试',progress.deferred.length]]:[]),
            ...(hasHeld?[['held','同商品暂缓',progress.held.length]]:[])].map(([kind,title,n])=><li key={kind} data-kind={kind}>{title} <b>{n}</b></li>)}
          {publishedAll && <li data-kind="complete">全部完成</li>}
        </ul>
      </div>
      <div className="qc-current-step">
        <div aria-live="polite" role="status"><small>当前步骤</small>{working?<><strong>{currentHeading}</strong>
          {phase!=='retry_wait' && retryRound>0 && <span> · {retryLabel}</span>}
          {activity?.receipt_retry>0 && <span> · 第 {activity.receipt_retry} 次回执重读</span>}
          {activity?.position>0 && (retryRound>0?<span> · 正在处理第 {activity.position} {unit}</span>:
            activity.total>=activity.position && <span> · 本次第 {activity.position} / {activity.total} {unit}</span>)}
          <ActionInfo items={currentAction.info}/>
          {phase==='checking_plans' && <small>{planTally?'千川已有计划已读 '+activity.plans_read+' / '+activity.plans_total+' 条。':'正在查询所选抖音号的已有计划。'}查重结束后才会填写草稿。</small>}
          {!activity && activeSubmission && <small>正在读取本机批次，随后会显示当前商品。</small>}</>:
          archived?<strong>{batch.pause_requested?'正在安全暂停本地任务':'任务已暂停并存档'}</strong>:
          needsStatus?<strong>请刷新本批进度，核实商品状态。</strong>:
          (hasReceipts || hasHeld) && progress.isolated?<strong>{receiptNotice}{continuable>0 && '其余 '+continuable+' '+unit+'可继续。'}</strong>:
          hasReceipts?<strong>等待核对 {progress.receipts.length} {unit}{waitingForPause?'暂停或发布回执':'发布回执'}</strong>:
          !working && pausedRow?<strong>批次已暂停</strong>:
          showSpend?<strong>等待启动 · {selection.count ?? 0} {unit}</strong>:
          batch.can_resume?<strong>常规待提交 {count} {unit}。</strong>:
          retryCount?<strong>常规队列已处理完，可单独查看 {retryCount} {unit}失败记录。</strong>:
          progress.review.length?<strong>{progress.review.length} {unit}需要复核，原因见下方明细。</strong>:
          batch.can_publish?<strong>本批等待确认发布。</strong>:
          <strong>本批处理结束</strong>}</div>
        {activity && <QianchuanActionHistory key={JSON.stringify([batch.batch_id,currentRow?.item_id,retryRound || 0])} activity={activity} row={currentRow} accountNames={accountNames}/>}
        {needsWeb && <div className="qc-help">{webOwner && webOwner!==owner?'当前网页登录为投放户 '+webOwner+'，请切回本批投放户 '+owner+'。':'本批使用千川网页登录，投放户 '+owner+'。'}{login}</div>}
        {!working && busy && <small>工具箱正在执行其他操作。可以先刷新本机进度，其他操作完成后即可继续本批。</small>}
      </div>
      {shownIssue && <BatchIssue key={shownIssue} title={!working && pausedRow?'上次停止原因':'最新错误'} message={shownIssue}>
        {!working && canPrioritize && <button type="button" disabled={busy || refreshing || waiting || dirty || !localReady}
          onClick={()=>action('prioritize',batch.batch_id,[pausedRow])}>重新加入队列</button>}
      </BatchIssue>}
      {checked && <p className="qc-summary" role="status">{checked}</p>}
      <div className="qc-controls qc-run-controls">
        {(showTargets || showSpend) && <details className="qc-run-options"><summary>调整处理范围</summary><div className="qc-controls">
          {showTargets && <label>处理对象<select value={runTarget?.id || ''} onChange={e=>chooseRun({target:e.target.value,mode:'all',quantity:'',ids:[]})}>
            {!runTarget && <option value="">请选择处理对象</option>}
            {targets.map(t=><option key={t.id} value={t.id}>{t.label}（{t.id==='remaining' && mainAccepted && runTarget===t?withConflicts.rows.length:t.rows.length} {unit}）</option>)}
          </select></label>}
          {showSpend && <>
            <label>本次处理<select value={choice.mode} onChange={e=>chooseRun({mode:e.target.value})}>
              <option value="all">全部待处理（{runRows.length} {unit}）</option>{!!runRows.length && <option value="three">前 {Math.min(3,runRows.length)} {unit}</option>}
              <option value="custom">自定义数量</option>
              {spendKind==='resolve_conflicts' && <option value="selected">勾选指定互斥计划</option>}</select></label>
            {choice.mode==='custom' && <label>处理{unit}数<input type="number" min="1" max={runRows.length} step="1" inputMode="numeric"
              value={choice.quantity} onChange={e=>chooseRun({quantity:e.target.value})}/></label>}
            {spendKind==='resolve_conflicts' && choice.mode==='selected' && <fieldset className="qc-conflict-items">
              <legend>选择本次计划</legend>
              {runRows.map(row=>{const id=batchRowId(row);return <label className="qc-check" key={id}><input type="checkbox" checked={choice.ids.includes(id)}
                onChange={e=>chooseRun({ids:e.target.checked?[...choice.ids,id]:choice.ids.filter(item=>item!==id)})}/>
                {row.plan_name || row.product_id} · {row.account_ids?.join('、') || row.product_id}</label>;})}
            </fieldset>}
            {spendKind==='publish_remaining' && !scopeError && <small className="qc-run-breakdown">本次含尚未提交 {countSelected(progress.queue)} {unit}、
              上次失败 {countSelected(progress.failed)} {unit}、已知互斥 {countSelected(progress.conflicts)} {unit}。
              {!mainAccepted && remainingConflicts>0 && '另有 '+remainingConflicts+' '+unit+'已知互斥暂时保留。'}</small>}
          </>}
        </div></details>}
        {showSpend && <>
            {(supportsRemaining || spendKind==='resolve_conflicts') && <ConflictToggle key={choiceKey+spendKind} label="遇到投放互斥时直接发布" checked={mainAccepted}
              disabled={busy || refreshing || !ready || !mainScope} onChange={on=>setConflictGrant(on?'main'+mainScope:'')}
              whenOff={spendKind==='resolve_conflicts'?'关闭时无法发布已互斥的计划。':'关闭时将跳过互斥计划，继续处理其余计划。'}/>}
            <div className="qc-run-submit">
              <button className="qc-primary" aria-describedby={progressId+'-cost'} disabled={busy || refreshing || !ready || !!scopeError ||
                (spendKind==='resolve_conflicts' && !mainAccepted) || (!frozen && (spendKind==='publish' || spendKind==='publish_remaining') && batch.can_publish && fresh && !valid)}
                onClick={()=>action(spendKind)}>开始批量建计划{!scopeError && '（'+selection.count+' '+unit+'）'}</button>
              <small id={progressId+'-cost'}>{scopeError || '本次 '+selection.count+' '+unit+' · 日预算合计 ¥'+money(selection.amount)}</small>
              {!scopeError && choice.mode!=='all' && selection.count<runRows.length && <small>其余 {runRows.length-selection.count} {unit}保留在原批次。</small>}
            </div>
          </>}
          {!regularAction && retryReady && !spendKind && !waiting && !dirty &&
            <button onClick={()=>chooseRun({target:'failed',mode:'all',quantity:''})}>查看失败{split?'计划':'商品'}的重试预算（{retryCount} {unit}）</button>}
          {!working && needsStatus && refreshControl}
          {hasReceipts && !batch.pause_requested && !dirty && !working && !needsStatus && batch.can_reconcile && <button className="qc-primary" disabled={busy || !ready} onClick={()=>action('reconcile')}>核对本批发布回执</button>}
          {canReview && !dirty && !showSpend && !waiting && reviewControl}
          {stalePreview && !dirty && !waiting && !canReview && <button className="qc-primary" disabled={!canPreview} onClick={()=>action('preview')}>按修改后的设置重新预览</button>}
      </div>
      {!!progress.conflicts.length && <details className="qc-batch-fold qc-conflict-scope" onToggle={e=>{
        if(!e.currentTarget.open){setConflictChoice('');setConflictGrant('');}
      }}>
        <summary>投放互斥，已跳过 <small>{progress.conflicts.length} {unit}</small></summary>
        <p>可在上方「处理对象」中批量确认互斥计划，也可在这里单独处理一条。</p>
        <label>选择要处理的互斥计划<select value={conflictRow?conflictChoice:''} disabled={busy || waiting || dirty}
          onChange={e=>{setConflictGrant('');setConflictChoice(e.target.value);}}>
          <option value="">请选择一条计划</option>{progress.availableConflicts.map(r=><option value={batchRowId(r)} key={batchRowId(r)}>{r.plan_name || r.product_id} · {r.product_id}</option>)}
        </select></label>
        {conflictRow && <div className="qc-conflict-choice">
          <p>本条商品 {conflictRow.product_id} · 抖音号 {(conflictRow.account_ids || []).join('、') || '待核实'} · 日预算 ¥{money(batch.budget)}</p>
          <ConflictToggle key={conflictChoice} scope="本条" label="直接发布这条互斥计划" checked={singleAccepted}
            disabled={!ready || busy || waiting || dirty || !conflictReady || !singleScope}
            onChange={on=>setConflictGrant(on?'single'+singleScope:'')} whenOff="关闭时保留这条计划的互斥记录。"/>
          <div className="qc-controls"><div className="qc-run-submit"><button className="qc-primary" aria-describedby={progressId+'-single-cost'}
            disabled={!singleAccepted || !ready || busy || refreshing || waiting || dirty || !conflictReady || !!singleConflict.error}
            onClick={()=>action('resolve_conflicts',batch.batch_id,[conflictRow])}>仅发布这 1 {unit}</button>
            <small id={progressId+'-single-cost'}>起始日预算合计 ¥{money(batch.budget)} · 确认后产生投放费用</small></div>
            <button disabled={busy || waiting || dirty || !localReady} onClick={()=>action('skip_conflict',batch.batch_id,[conflictRow])}>本批永久跳过这条</button></div>
        </div>}
      </details>}
      {canRegroup && !archived && <details key={editKey} className="qc-batch-fold qc-regroup" onToggle={e=>{if(!e.currentTarget.open)setGroupEdit(null);}}>
        <summary>调整本批建计划方式 <small>{batch.independent_account_ids.length?batch.independent_account_ids.length+' 个号单独建':'所选号合建'}</small></summary>
        <QianchuanPlanGrouping accounts={batch.account_ids.map(id=>({id,name:accountNames?.get(id) || id}))} independentIds={edit?.ids || batch.independent_account_ids}
          onChange={changeGroups} disabled={busy || working || needsStatus || !localReady}/>
        <p className="qc-help">{editable.length} 条未提交记录可调整{rows.length>editable.length?'，另有 '+(rows.length-editable.length)+' 条保留原记录':''}。
          {editableFailures>0 && '其中 '+editableFailures+' 条上次失败，保存后会按新分组重新准备。'}</p>
        {dirty && <div className="qc-controls">
          <button className="qc-primary" disabled={busy || working || needsStatus || !localReady} onClick={()=>action(edit.proposal?'regroup':'regroup_preview')}>
            {edit.proposal?'保存本批建法':'预览调整后的计划'}</button>
          <button disabled={busy || working} onClick={()=>setGroupEdit(null)}>放弃调整</button></div>}
        {edit?.proposal && <div className="qc-regroup-preview"><p role="status"><strong>调整后共 {edit.proposal.rows.length} 条计划</strong>
          {planDelta!==0 && '（'+(planDelta>0?'增加 ':'减少 ')+Math.abs(planDelta)+' 条）'} · 待提交 {edit.proposal.publishable_count} 条，
          起始日预算合计 ¥{money(edit.proposal.daily_budget_total)}{Number(edit.proposal.daily_budget_total)!==Number(batch.daily_budget_total) &&
            '（调整前 ¥'+money(batch.daily_budget_total)+'）'}</p>
          <div className="qc-scroll"><table><thead><tr><th>商品 ID</th><th>计划名称</th><th>本条抖音号</th><th>状态</th></tr></thead><tbody>
            {edit.proposal.rows.map(r=><tr key={batchRowId(r)}><td>{r.product_id}</td><td>{r.plan_name || '待命名'}</td>
              <td>{(r.target_account_ids || r.account_ids || []).join('、')}</td><td>{r.has_submission_evidence?'保留原提交记录':r.status==='ready'?'可提交':r.message || labels[r.status]}</td></tr>)}
          </tbody></table></div></div>}</details>}
      <details key={working?'live':'idle'} className="qc-batch-fold" open={!working && batch.started && !progress.queue.length && !hasReceipts || undefined}>
      <summary>{batch.started && !working?'处理汇总':'商品明细'} <small>{split?productCount+' 款商品 · '+rows.length+' 条计划':rows.length+' 款'}</small></summary>
      {!hasReceipts && firstIssue && <p className="qc-help">上次商品处理记录 · {firstIssue.plan_name || firstIssue.product_id}{firstIssue.message?' · '+firstIssue.message:''}</p>}
      {canReview && <div className="qc-summary"><strong>待复核 {needAccounts+needPlans} {unit}</strong>
        {showSpend && reviewControl}{reviewReasons}</div>}
      <div className="qc-controls qc-batch-filters" aria-label="筛选批次商品">{[['all','全部'],['published','成功'],['conflicts','互斥'],
        ['failed','失败'],['skipped','跳过'],['receipts','待回执'],...(progress.deferred.length?[['deferred','待重试']]:[]),
        ...(hasHeld?[['held','同商品暂缓']]:[]),...(progress.review.length?[['blocked','待复核']]:[])].map(([key,name])=>
        <button key={key} aria-pressed={group===key} onClick={()=>setFilter(key)}>{name} {filters[key].length}</button>)}</div>
      {shown.length>0?<div className="qc-scroll"><table><thead><tr><th>商品 ID</th><th>计划名称</th><th>本条抖音号</th><th>状态</th><th>处理说明</th></tr></thead><tbody>
        {shown.map(row=>{const ids=row.account_ids ?? batch.product_accounts?.[row.product_id] ?? (fresh?productAccounts?.[row.product_id]:null);
          return <tr key={batchRowId(row)}><td>{row.product_id}</td><td>{row.plan_name || '待生成'}</td>
          <td>{Array.isArray(ids)?ids.join('、') || (row.target_account_ids || []).join('、') || (row.product_outcome?'本次跳过':'待核实'):'待核对'}</td>
          <td>{row.blocked_by_receipt?'同商品暂缓':isDeliveryConflict(row)?'投放互斥，已跳过':row.product_outcome==='product_unavailable'?'千川确认不可投':row.product_outcome==='product_no_match'?'选品无匹配':
            row.recheck_kind==='accounts'?'待核实可选号':row.recheck_kind==='coverage'?'待核实已有计划':
            currentRow===row?phaseName:labels[row.status] || row.status}</td>
          <td>{rowMessage(row)}{row.plan_id && <small>{row.plan_id}</small>}<QianchuanTaskGuidance row={row}/>
            {!row.recheck_kind && <Diagnostic info={row.diagnostic} onSettings={visible?()=>document.getElementById('qc-campaign-settings')?.scrollIntoView({block:'start'}):undefined}/>}
            {row.product_outcome && <button disabled={archived || busy || working || needsStatus || dirty || row.blocked_by_receipt || !readReady} onClick={()=>action('recheck',batch.batch_id,[row])}>重新检查本款资格</button>}</td></tr>;})}
      </tbody></table></div>:<p className="qc-help">当前没有这类商品。</p>}
      </details>
      <details className="qc-batch-fold"><summary>投放设置与批次管理</summary>
        <p className="qc-summary"><strong>广告账户 {batch.account_id}</strong> · 每条日预算 ¥{money(batch.budget)} · 目标 ROI {batch.roi ?? '待核对'}</p>
        {Array.isArray(batch.account_ids) && <dl className="qc-batch-config">
          {[['抖音号',batch.account_ids.join('、')],['达人联投',tri(batch.auto_accounts)],['主页视频',batch.include_videos?'匹配并添加':'不添加'],
            ['全部无视频时',batch.pause_when_empty?'发布后暂停':'保留计划'],['智能优惠券',tri(batch.smart_coupon)],['AIGC 动态创意',tri(batch.aigc_creative)],
            ['含达人佣金出价',tri(batch.commission)]].map(([label,value])=><div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>}
        <div className="qc-controls">{!needsStatus && refreshControl}
          {visible && !previewHost && <button disabled={!canPreview} onClick={()=>action('preview')}>预览整批发布</button>}
          {!taskFocus && !!otherBatches.length && <label>恢复其他批次<select disabled={!localReady || busy || working || refreshing} value="" onChange={event=>refresh(event.target.value,true)}>
            <option value="">选择本机未完成的批次</option>{otherBatches.map(item=><option key={item.batch_id} value={item.batch_id}>{item.total} 款 · 批次 {item.batch_id.slice(-8)}</option>)}
          </select></label>}</div>
      </details>
    </div>}
  </section>;
  const archive=taskFocus && <QianchuanTaskArchive owner={owner} ready={localReady} working={working || loadingTask} busy={busy} batch={batch} selectedId={taskFocus.id} call={call}
    onNew={()=>onSelectTask?.(owner,'')} onRestore={data=>onSelectTask?.(owner,data.batch_id)}
    onUpdate={data=>{sequence.current++;setBatch(data);}} onLock={onTaskLock} onConnect={onConnect} accountNames={accountNames}/>;
  const showPanel=showUnstartedPreview || !batch?.batch_id || frozen || batch.started || activeSubmission || activity || hasReceipts;
  return <>{archive && (taskHost?createPortal(archive,taskHost):archive)}{showPanel && (atTop?createPortal(panel,progressHost):panel)}
    {visible && previewHost && !fresh && !stalePreview && createPortal(startControls,previewHost)}</>;
}
