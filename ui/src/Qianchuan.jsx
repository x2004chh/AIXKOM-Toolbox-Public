import Feedback from './Feedback.jsx';
import {useFeedback, NOTICE_MS} from './useFeedback.js';
import {NOT_MIGRATED} from './bridge/runtime.js';
import {checkedReply, scanResult, staleReply} from './qianchuanReply';
import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Check, ChevronRight, Expand, RefreshCw, ScanSearch, Layers3, SlidersHorizontal, Store, Upload, ListChecks} from 'lucide-react';
import QianchuanCatalog from './QianchuanCatalog.jsx';
import {includedProducts} from './qianchuanCatalog';
import {restrictNewPlanDraft} from './qianchuanCoverage';
import QianchuanFileComparison from './QianchuanFileComparison';
import QianchuanPrepare from './QianchuanPrepare';
import QianchuanPlanGrouping from './QianchuanPlanGrouping';
import {batchTasks} from './qianchuanWebBatchProgress';
import useQianchuanTaskFocus from './useQianchuanTaskFocus';
import {QianchuanNames,usePlanNames} from './QianchuanNames';
import QianchuanAccountLookup from './QianchuanAccountLookup';
import QianchuanManualRoi from './QianchuanManualRoi';
import QianchuanWebReceipts from './QianchuanWebReceipts';
import QianchuanWebRoi from './QianchuanWebRoi';
import QianchuanOAuth from './QianchuanOAuth';
import {Diagnostic} from './QianchuanDiagnostic';
import useQianchuanSession from './useQianchuanSession';
import useQianchuanBatchAccounts from './useQianchuanBatchAccounts';
import useQianchuanLookupLibrary from './useQianchuanLookupLibrary';
import {resolvedSessionFault,sessionFault,sessionName,sessionStatus} from './qianchuanSessionStatus';
import QianchuanWorkflow,{QianchuanConnection,connectionNames,savedChannel,rememberChannel} from './QianchuanWorkflow';
import './qianchuan.css';
import './qianchuanLookupResults.css';

const defaults = {budget: '', roi: '', include_videos: true, pause_when_empty: false, commission: false,
  aigc: false, timing:'long', start_date:'', end_date:''};
const emptyShop = {app_key:'', app_secret:'', token:''};
const noProducts = [];
const filters = {all: '全部商品', missing: '缺商品卡计划', covered: '已有计划', review: '待核对'};
const actionNames = {active: '创建并开启', pause: '建后暂停', skip: '跳过', change: '修改'};
const statusNames = {ENABLE: '已开启', DISABLE: '已暂停', DELETE: '已删除', DELETED: '已删除',
  TIME_DONE:'已结束', active: '已开启', paused: '已暂停', pause: '已暂停', enabled: '已开启',
  published: '已创建', created: '已创建', success: '成功', changed: '已修改', skip: '跳过',
  skipped: '跳过', updated: '已修改', pause_pending:'已建，暂停待处理', pending:'回执待核对',
  error: '失败', failed: '失败', unknown: '待核对', partial: '需复核'};
const settingNames = {include_videos:'一键添加所选号下与本商品匹配的主页视频',pause_when_empty:'所选号均无可选主页视频时，建好后暂停'};
const apiSwitches=[['aigc','aigc_creative','AIGC 动态创意'],['commission','commission','含达人佣金出价']];
const money = value => Number.isFinite(Number(value)) && value != null ? Number(value).toLocaleString('zh-CN', {maximumFractionDigits: 2}) : '—';
const toggle = (ids, id) => ids.includes(id) ? ids.filter(item => item !== id) : [...ids, id];
const apiDraftKey=draft=>draft?JSON.stringify([draft.owner,draft.rows.map(r=>[r.id,r.target_account_ids]),draft.authors.map(a=>a.id),draft.independent_account_ids]):'';
function parseShopProducts(text) {
  const products = new Map();
  for (const [index, line] of text.split(/\r?\n/).entries()) {
    if (!line.trim()) continue;
    const [id, ...parts] = line.trim().split('\t');
    if (!/^[1-9]\d{5,19}$/.test(id.trim())) throw Error('商品清单第 ' + (index+1) + ' 行需要完整数字商品 ID。');
    products.set(id.trim(), {id:id.trim(), name:parts.join(' ').trim()});
  }
  return [...products.values()];
}
function templateValues(saved) {
  if (!saved || typeof saved !== 'object') return {...defaults};
  return Object.fromEntries(Object.entries(defaults).map(([key, fallback]) => {
    const value = saved[key];
    if ((key === 'budget' || key === 'roi') && typeof value === 'number' && Number.isFinite(value)) return [key, String(value)];
    return [key, typeof value === typeof fallback ? value : fallback];
  }));
}
function Table({columns, children, empty}) {
  return <div className="qc-scroll"><table><thead><tr>{columns.map((value, i) => <th key={i}>{value}</th>)}</tr></thead>
    <tbody>{children}</tbody></table>{empty && <p className="qc-empty">{empty}</p>}</div>;
}
function Choice({label, checked, onChange, disabled}) {
  return <input type="checkbox" aria-label={label} checked={checked} onChange={onChange} disabled={disabled}/>;
}
function lockRemaining(plan, now, scannedAt) {
  if (plan.remaining_seconds == null) return null;
  return Math.max(0, Math.ceil(Number(plan.remaining_seconds) - (now - scannedAt) / 1000));
}
function cooldown(plan, now, scannedAt) {
  const seconds = lockRemaining(plan, now, scannedAt);
  if (seconds == null) return '以预览核对为准';
  if (seconds <= 0) return '可修改';
  const unlock = Number(plan.unlock_at) > 0 ? Number(plan.unlock_at)*1000 : scannedAt + plan.remaining_seconds*1000;
  const time = new Intl.DateTimeFormat('zh-CN',{timeZone:'Asia/Shanghai',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false}).format(unlock);
  return '剩余 ' + Math.ceil(seconds / 60) + ' 分钟 · 北京时间 ' + time + ' 可改';
}
function Receipt({rows, names}) {
  return <section className="qc-card" aria-label="操作回执"><h2>操作回执</h2>
    <Table columns={['商品 / 计划', '结果', '说明']} empty={!rows.length && '平台未返回逐项结果。'}>
      {rows.map((row, index) => <tr key={index}><td>{row.plan_name || row.name || names.get(row.id) || row.id}
        {row.accounts?.length>0 && <small>{row.accounts.join('、')}</small>}<small>{row.plan_id || row.id}</small></td>
        <td>{statusNames[row.status] || row.status || '待核对'}</td><td>{row.message || '—'}{row.journal_error && <small>进度未保存，请保留当前结果</small>}</td></tr>)}
    </Table></section>;
}

export default function Qianchuan({active, ready, call}) {
  const [channel,setChannel]=useState(savedChannel),[workflowStep,setWorkflowStep]=useState('connect');
  const channelRef=useRef(channel);channelRef.current=channel;
  const ownerHistory=useRef({web:'',api:''});
  const [account, setAccount] = useState(''), [adv, setAdv] = useState(''), [token, setToken] = useState('');
  const [compare, setCompare] = useState(''), [sheetPage,setSheetPage]=useState(0);
  const [serviceKnown,setServiceKnown]=useState(false),[showSettings,setShowSettings]=useState(false);
  const [pendingAuth,setPendingAuth]=useState('');
  const [draftRevision,setDraftRevision] = useState(0);
  const [manualIds,setManualIds] = useState([]);
  const [catalogOpen,setCatalogOpen]=useState(false);
  const [pickedDraft,setLookupDraft]=useState(null),[batchSource,setBatchSource]=useState(null);
  function toggleManual(id) {setLookupDraft(null);setManualIds(list=>toggle(list,id));}
  const [shop, setShop] = useState(emptyShop), [autoShop, setAutoShop] = useState(false);
  const [connecting, setConnecting] = useState(false), [task, setBusy] = useState(''), lock = useRef(false);
  const [accountName,setAccountName]=useState(''),[changing,setChanging]=useState(false),changingRef=useRef(false);
  const busy=task || (changing?'正在核对开放平台授权与投放账户…':'');
  const accountGuard=useCallback(value=>{changingRef.current=value;setChanging(value);},[]);
  const [error, setError] = useState(''), [notice, setNotice, dismissNotice] = useFeedback('', undefined, '千川乘方');
  const [tab, setTab] = useState('scan'), [filter, setFilter] = useState('all');
  const entryChosen=useRef(false);
  const [taskHost,setTaskHost]=useState(null),[queueWorking,setQueueWorking]=useState(false),[taskLocked,setTaskLocked]=useState(false);
  const [scan, setScan] = useState(null), [selected, setSelected] = useState([]), [plans, setPlans] = useState([]);
  const [accounts, setAccounts] = useState(null), [accountIds, setAccountIds] = useState([]);
  const apiPreparation=useRef('');
  const [apiIndependent,setApiIndependent]=useState([]),[apiTargets,setApiTargets]=useState({});
  const [baseValues, setValues] = useState({...defaults}), [target, setTarget] = useState('');
  const [preview, setPreview] = useState(null), [receipt, setReceipt] = useState(null);
  const [diagnostic,setDiagnostic]=useState(null),[apiOpen,setApiOpen]=useState(false);
  const scrollPage=useRef(null);
  const [batchProgressHost,setBatchProgressHost]=useState(null);
  const errorBox=useRef(null);
  const [recovery,setRecovery]=useState(null);
  const [authFault,setAuthFault]=useState(null);
  const [reading,setReading]=useState(''),readingLock=useRef(false);
  const session=useQianchuanSession(active,ready,call);
  const jobState=useQianchuanBatchAccounts(call,ready);
  const switchBusy=!!(task || queueWorking || taskLocked || reading || session.working || jobState.working || jobState.job.state==='running');
  const webAccount=String(session.session?.account_id || '');
  if(account)ownerHistory.current.api=account;
  if(webAccount)ownerHistory.current.web=webAccount;
  const connectionOwner=mode=>mode==='api'?(account || ownerHistory.current.api):(webAccount || ownerHistory.current.web || (mode==='hybrid'?account || ownerHistory.current.api:''));
  const libraryOwner=connectionOwner(channel);
  const {focus:taskFocus,select:selectTask}=useQianchuanTaskFocus(libraryOwner);
  const viewingSavedBatch=channel!=='api' && !!libraryOwner && taskFocus.mode==='saved';
  const selectBatch=useCallback((owner,id,created=false)=>{
    selectTask(owner,id,created);
    entryChosen.current=true;setTab('build');setWorkflowStep('review');setPreview(null);setError('');setNotice('');
    if(!created)scrollPage.current?.scrollTo(0,0);
  },[selectTask]);
  function detachTask(){
    if(channel!=='api' && !queueWorking && !taskLocked && libraryOwner && (!taskFocus.explicit || taskFocus.mode!=='new'))selectTask(libraryOwner,'');
  }
  const [webGrouping,setWebGrouping]=useState(null);
  const webIndependentIds=webGrouping?.owner===libraryOwner?webGrouping.ids:noProducts;
  function changeWebIndependent(ids){detachTask();setWebGrouping({owner:libraryOwner,ids});}
  useEffect(()=>{
    if(channel==='api' || !active || !ready || !serviceKnown || !libraryOwner || entryChosen.current || taskFocus.explicit && !taskFocus.id)return;
    let live=true;
    call('qianchuan_workbench_batch','status',{advertiser_id:libraryOwner,...(taskFocus.id?{batch_id:taskFocus.id}:{})}).then(reply=>{
      if(!live || entryChosen.current || !reply?.ok)return;
      const batch=reply.data;
      if(batch?.batch_id && batch.account_id===libraryOwner && (taskFocus.id?taskFocus.id===batch.batch_id:!!batch.activity)){
        entryChosen.current=true;
        if(!taskFocus.id)selectTask(libraryOwner,batch.batch_id);
        setTab('build');setWorkflowStep('review');
      }
    }).catch(()=>{});
    return ()=>{live=false;};
  },[channel,active,ready,serviceKnown,libraryOwner,call,taskFocus,selectTask]);
  const library=useQianchuanLookupLibrary(libraryOwner,ready && serviceKnown,call);
  const catalogRows=library.catalog?.items || noProducts;
  const sheetRows=useMemo(()=>includedProducts(catalogRows,library.excluded),[catalogRows,library.excluded]);
  const sheetLabel=library.catalog?.label || '';
  const savedTime=library.catalog?.updated_at?new Date(library.catalog.updated_at*1000).toLocaleString('zh-CN',{month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit'}):'';
  useEffect(()=>{setManualIds([]);setSheetPage(0);setWorkflowStep('connect');setTab('scan');setBatchSource(null);resetSelection();setReceipt(null);},[libraryOwner]);
  useEffect(()=>{
    if(!library.loaded)return;
    const available=new Set(sheetRows.map(p=>p.id));
    setManualIds(previous=>previous.every(id=>available.has(id))?previous:previous.filter(id=>available.has(id)));
  },[sheetRows,library.loaded]);
  useEffect(()=>{
    setLookupDraft(draft=>draft?.owner && libraryOwner && draft.owner!==libraryOwner?null:draft);
  },[libraryOwner]);
  useEffect(()=>{setCatalogOpen(false);},[libraryOwner,active]);
  useEffect(()=>{setSheetPage(i=>Math.min(i,Math.max(0,Math.ceil(sheetRows.length/20)-1)));},[sheetRows.length]);
  async function changeExclusions(action,ids) {
    const changed=await library.changeExclusions(action,ids);
    if(action==='exclude'){
      const removed=new Set(ids);
      setManualIds(list=>list.filter(id=>!removed.has(id)));
      setLookupDraft(draft=>{
        if(!draft)return draft;
        const rows=draft.rows.filter(p=>!removed.has(p.id));
        return {...draft,rows};
      });
      if(selected.some(id=>removed.has(id)))pick(selected.filter(id=>!removed.has(id)));
    }
    return changed;
  }
  const webState=session.session?sessionStatus(session.session,'qianchuan'):null;
  const webReady=ready && !!webAccount && webAccount===libraryOwner && webState?.ready===true;
  const lookupWebReady=webReady;
  const restoringOwner=!account && !lookupWebReady && (session.loading || sessionStatus(session.session,'qianchuan').pending || pendingAuth==='restoring');
  const webScope=session.scope+'|'+libraryOwner;
  const matchingSource=library.loaded && batchSource?.contextOwner===libraryOwner && batchSource.sessionScope===webScope &&
    batchSource.catalog===library.catalog && batchSource.excluded===library.excluded && batchSource.savedReview===library.last_review &&
    batchSource.importReview===library.plan_import && batchSource.authorSelection===library.authors?batchSource:null;
  const batch=matchingSource?.independentSelection===webIndependentIds?matchingSource:null;
  const explicitDraft=restrictNewPlanDraft(batch,pickedDraft);
  const automaticDraft=!manualIds.length && !(channel==='api' && accounts && selected.length) && batch?.rows.length?batch:null;
  const lookupDraft=explicitDraft || automaticDraft;
  const prepareAuthors=lookupDraft?.authors || (!manualIds.length?matchingSource?.authors:undefined);
  useEffect(()=>{
    if(!resolvedSessionFault(authFault,session.session,session.confirmations))return;
    setError('');setDiagnostic(null);setAuthFault(null);
    setNotice(sessionName(authFault.key)+'会话已就绪。'+(recovery?.retry?'可重新执行刚才的读取。':''),recovery?.retry ? 0 : NOTICE_MS);
  },[authFault,session.session,session.confirmations,recovery]);
  const [savedTemplate, setSavedTemplate] = useState(null);
  const apiPreferences=library.campaignPreferences;
  const apiPreferencesReady=!!account && apiPreferences.owner===account && apiPreferences.loaded;
  const template=templateValues(savedTemplate),values={...baseValues};
  for(const [field,key] of apiSwitches){
    const choice=apiPreferencesReady?apiPreferences.values[key]:null;
    values[field]=choice==='on' || (choice!=='off' && template[field]);
  }
  const apiSwitchKey=JSON.stringify([account,apiPreferencesReady,values.aigc,values.commission]);
  const currentApiSwitchKey=useRef(apiSwitchKey);
  currentApiSwitchKey.current=apiSwitchKey;
  const loadedAccount = useRef(null),accountRevision=useRef(0);
  const [now, setNow] = useState(Date.now);
  const request = async (act, payload = {}) => {
    const scoped=['scan','accounts','preview','publish','roi_preview','roi_apply','local_receipts','pause_retry','save_template','lookup_plans'].includes(act);
    const stamp=accountRevision.current;
    if(scoped && (channelRef.current!=='api' || !account || libraryOwner!==account))throw Error('当前未选择已连接的 API 投放户，请在顶部选择开放平台 API 并连接账户。');
    try{
      const result=await call('qianchuan',act,scoped?{...payload,expected_advertiser_id:account}:payload);
      if(checkedReply(result,'未收到有效的千川服务响应。')===staleReply)return staleReply;
      if(scoped && (stamp!==accountRevision.current || channelRef.current!=='api'))throw Error('投放账户或接入方式已变更，请在当前方式重新核对。');
      return result.data;
    }catch(err){
      if(scoped){
        try{const state=await call('qianchuan','status',{});if(state?.ok && state.data && stamp===accountRevision.current)updateAccountStatus(state.data);}catch{}
      }
      throw err;
    }
  };
  useEffect(() => {
    if (!ready || !active) return;
    let current=true,readingStatus=false;
    async function sync() {
      if(readingStatus || changingRef.current)return;
      readingStatus=true;const stamp=accountRevision.current;
      try{
        const result=await call('qianchuan','status',{});
        if(!current || changingRef.current || stamp!==accountRevision.current)return;
        if(!result?.ok || !result.data)throw Error(result?.error || '未收到账户状态。');
        updateAccountStatus(result.data);
      }catch(err){if(current && loadedAccount.current===null){setError(err.message);setServiceKnown(true);}}
      finally{readingStatus=false;}
    }
    sync();const timer=setInterval(sync,15000);window.addEventListener('focus',sync);
    return ()=>{current=false;clearInterval(timer);window.removeEventListener('focus',sync);};
  }, [ready, active, call, webAccount]);
  useEffect(() => {
    if (!active || tab !== 'roi') return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active, tab]);
  useEffect(() => { if (!active) {setToken('');setShop(emptyShop);} }, [active]);
  function showError(err,recover) {
    const info=err?.diagnostic || null;
    setError(err?.message || String(err));setDiagnostic(info);
    const reportedKind=info?.session_kind || info?.kind;
    const accountKind=reportedKind==='catalog'?'shop':reportedKind==='qianchuan'?'qianchuan':null;
    const occasion=!!accountKind && ['login_required','login_verification','page_loading','shop_selection','account_selection','permission_required','session_expired','login_expired','account_mismatch'].includes(info?.code);
    const safe=info?.write_state!=='unknown'?(occasion?{...recover,kind:accountKind}:recover):null;
    setRecovery(safe || null);
    const fault=sessionFault(info,accountKind || safe?.kind,session.session,session.confirmations);
    setAuthFault(fault);
    if(fault)session.refresh(fault.key==='catalog'?'shop':'qianchuan').catch(()=>{});
    requestAnimationFrame(()=>errorBox.current?.scrollIntoView({block:'nearest'}));
  }
  async function run(label, work, recover) {
    if (lock.current || changingRef.current) return;
    lock.current = true; setBusy(label); setError(''); setNotice('');setDiagnostic(null);setRecovery(null);setAuthFault(null);
    try { await work(); } catch (err) {showError(err,recover);}
    finally { lock.current = false; setBusy(''); }
  }
  async function runRead(label, work, recover) {
    if(readingLock.current || changingRef.current)return;
    readingLock.current=true;setReading(label);setError('');setNotice('');setRecovery(null);setDiagnostic(null);setAuthFault(null);
    try {await work();} catch(err) {showError(err,recover);} finally {readingLock.current=false;setReading('');}
  }
  function resetSelection() {
    setSelected([]); setPlans([]); setAccounts(null); setAccountIds([]); setPreview(null);
    setApiIndependent([]);setApiTargets({});
  }
  function clearAccountData(previous,id) {
    setManualIds([]);setLookupDraft(null);setTarget('');setFilter('all');
    setError('');setRecovery(null);setDiagnostic(null);setAuthFault(null);
    setScan(null);resetSelection();setReceipt(null);
  }
  function updateAccountStatus(data) {
    setServiceKnown(true);
    const id=data.connected?String(data.advertiser_id || ''):'',old=loadedAccount.current;
    if(old===id)return;
    accountRevision.current++;loadedAccount.current=id;
    const sameWebOwner=!!webAccount && (old || webAccount)===(id || webAccount);
    if(channelRef.current==='api'){
      if(sameWebOwner){setScan(null);resetSelection();setReceipt(null);}
      else clearAccountData(old,id);
    }
    setAccountName('');setAccount(id);setAdv(id);setConnecting(false);
    setSavedTemplate(data.template || null);setValues(templateValues(data.template));
    setAutoShop(Boolean(data.shop_catalog_enabled || data.shop_connected));setCompare((data.compare_ids || []).join('，'));
    setShop(emptyShop);setToken('');
    if(channelRef.current==='api' && old && !sameWebOwner){setTab('scan');setWorkflowStep('lookup');setApiOpen(false);setNotice(id?'已切换投放户 '+id+'。':'开放平台连接已结束。可重新授权，或在顶部切换到千川网页登录。');}
  }
  async function refresh() {
    if (!autoShop && !catalogRows.length && sheetLabel) throw Error('当前清单为 0 款，可更新在售商品。');
    const data = scanResult(await request('scan', {shop_products: sheetRows}));
    if (!data) return false;
    const time = Date.now();
    setScan({...data, time}); setNow(time); resetSelection();
    return true;
  }
  function scanAgain() {
    run('扫描账户商品…', async () => {
      if (!await refresh()) return;
      setReceipt(null); setFilter('missing');
    });
  }
  function acceptConnection(data) {
    const id=String(data?.advertiser_id || '');
    if (!id) throw Error('未取得已连接的广告账户。请重新查看账户状态。');
    if(libraryOwner===id)resetSelection();
    else clearAccountData(loadedAccount.current,id);
    accountRevision.current++;loadedAccount.current=id;
    setSavedTemplate(data.template || null);setValues(templateValues(data.template));
    setAdv(id);setAccount(id);setConnecting(false);setAutoShop(Boolean(data.shop_catalog_enabled));
    setCompare((data.compare_ids || []).join('，'));setToken('');setShop(emptyShop);
    setServiceKnown(true);setShowSettings(false);setApiOpen(false);
    setTab('scan');setNotice('投放户已连接。可在「批量建计划」使用该户已核实的清单。');
    scrollPage.current?.scrollTo(0,0);
  }
  function connect(event) {
    event.preventDefault();
    if (switchBusy || changingRef.current || !adv.trim() || !token.trim()) return;
    const compareIds = [...new Set(compare.trim().split(/[\s,，、]+/).filter(id => id && id !== adv.trim()))];
    if (!/^\d+$/.test(adv.trim()) || compareIds.some(id => !/^\d+$/.test(id))) {setError('广告账户 ID 仅接受完整数字。');return;}
    const credentials = {advertiser_id: adv.trim(), token: token.trim(), compare_ids: compareIds};
    if (Object.values(shop).some(value => value.trim())) {
      if (!Object.values(shop).every(value => value.trim())) {setError('请完整填写抖店目录授权的三项信息。');return;}
      credentials.shop_credentials = Object.fromEntries(Object.entries(shop).map(([key,value]) => [key,value.trim()]));
    }
    setToken('');setShop(emptyShop);
    run('验证账户…', async () => {
      acceptConnection(await request('connect', credentials));
    });
  }
  function go(next,keepSavedBatch=false) {
    entryChosen.current=true;
    if(next==='build' && !keepSavedBatch)detachTask();
    setPreview(null); setError(''); setNotice('');setDiagnostic(null);setAuthFault(null);setRecovery(null); setTab(next);scrollPage.current?.scrollTo(0,0);
    if(next==='scan')setWorkflowStep('lookup');
    if(next==='build' && !keepSavedBatch)setWorkflowStep('settings');
  }
  function chooseChannel(next){
    if(next===channel || switchBusy || changingRef.current || !ready)return;
    channelRef.current=next;setChannel(next);rememberChannel(next);
    entryChosen.current=true;setPreview(null);setError('');setDiagnostic(null);setRecovery(null);setAuthFault(null);setShowSettings(false);
    const nextOwner=connectionOwner(next);
    const sameOwner=!!libraryOwner && nextOwner===libraryOwner;
    if(!sameOwner){setLookupDraft(null);setBatchSource(null);resetSelection();setReceipt(null);setTab('scan');setWorkflowStep('lookup');}
    else if(viewingSavedBatch && next==='api'){setTab('scan');setWorkflowStep('lookup');}
    else if(next!=='api' && taskFocus.mode==='saved' && tab==='build'){setWorkflowStep('review');}
    else if(tab==='build')setWorkflowStep('settings');
    setNotice('已切换为'+connectionNames[next]+'。'+(sameOwner?'同一投放户的查漏结果与已选商品已保留。':'已切换到该方式对应的投放户。')+'切换不会自动查询或发布。');
  }
  function goStep(next){
    if(switchBusy)return;
    if(next==='connect' || next==='lookup' || next==='products'){go('scan',true);setWorkflowStep(next);return;}
    go('build',next==='review' && viewingSavedBatch);setWorkflowStep(next);
  }
  function prepareSelection(draft){
    const reuse=channel==='api' && account && !!accounts && selected.length && apiPreparation.current===apiDraftKey(draft);
    setLookupDraft(draft);setPreview(null);
    if(!reuse){setAccounts(null);setAccountIds([]);setSelected([]);}
    go('build');
    if(!reuse && channel==='api' && account && draft.owner===account)loadAccounts(draft);
  }
  function pick(ids) {
    setSelected(ids); setAccounts(null); setAccountIds([]); setPreview(null);
    setApiIndependent([]);setApiTargets({});
  }
  function chooseApiAccounts(ids) {
    setAccountIds(ids);setApiIndependent(previous=>previous.filter(id=>ids.includes(id)));setPreview(null);
  }
  function loadAccounts(fromLookup=false) {
    const draft=fromLookup===true?lookupDraft:fromLookup?.rows?fromLookup:null;
    const pids=draft?draft.rows.filter(p=>!library.excluded.has(p.id)).map(p=>p.id):selected;
    run('读取可选抖音号…', async () => {
      const data = await request('accounts', {product_ids:pids});
      if (!Array.isArray(data.items)) throw Error('未取得抖音号列表。');
      if(draft){
        const matches=draft.authors.map(a=>{
          const hits=data.items.filter(p=>p.show_id?.toLowerCase()===a.id.toLowerCase());
          if(!hits.length && draft.rows.every(r=>Array.isArray(r.target_account_ids) && !r.target_account_ids.includes(a.id)))return null;
          if(hits.length!==1)throw Error('当前 API 未能核实「'+a.name+'」的授权抖音号。请使用本页的千川网页登录核实。');
          return hits[0];
        }).filter(Boolean);
        const byHandle=new Map(matches.map(a=>[a.show_id.toLowerCase(),a.id]));
        setApiIndependent((draft.independent_account_ids || []).map(h=>byHandle.get(h.toLowerCase())).filter(Boolean));
        setApiTargets(Object.fromEntries(draft.rows.filter(r=>Array.isArray(r.target_account_ids))
          .map(r=>[r.id,r.target_account_ids.map(h=>byHandle.get(h.toLowerCase())).filter(Boolean)])));
        setSelected(pids);setLookupDraft(draft);setAccounts(matches.map(a=>({...a,fromLookup:true})));setAccountIds(matches.map(a=>a.id));
        apiPreparation.current=apiDraftKey(draft);
        setPreview(null);setReceipt(null);setApiOpen(true);go('build');return;
      }
      setLookupDraft(null);
      const savedIds = savedTemplate?.account_ids;
      const restored = Array.isArray(savedIds) ? data.items.filter(a => savedIds.includes(a.id)).map(a=>a.id) : [];
      if (Array.isArray(savedIds)) setNotice('常用抖音号已选 '+restored.length+' 个，本批不可选 '+(savedIds.length-restored.length)+' 个。');
      setApiIndependent(restored.filter(id=>savedTemplate?.independent_account_ids?.includes(id)));setApiTargets({});
      setAccounts(data.items); setAccountIds(restored); setPreview(null); setReceipt(null); setTab('build');
    });
  }
  async function loadShopTable(workbench,combined=false) {
      if(combined && libraryOwner && webAccount && libraryOwner!==webAccount)throw Error('当前千川网页登录在另一个投放户。请先为所选投放户载入商品清单，或在「更多商品来源」沿用同店的已存清单。');
      const result = workbench?await call('read_doudian_workbench',combined):await call('choose_qianchuan_product_file');
      if (checkedReply(result,'商品清单读取失败。')===staleReply) return staleReply;
      const data = workbench ? result : result.data;
      if (!data) return null;
      if (!Array.isArray(data.items)) throw Error('未取得完整商品清单。');
      if (workbench && (data.complete!==true || data.items.length !== data.total)) throw Error('抖店在售清单没有读全，上次的清单已保留。');
      const rows=await library.catalogAction('catalog',{items:data.items,label:workbench?'抖店 · 售卖中':data.filename});
      setLookupDraft(null);
      if(!workbench)setManualIds([]);
      setScan(null); resetSelection(); setReceipt(null);
      return rows;
  }
  function readShopTable(workbench) {
    runRead(workbench?'正在后台更新在售商品…':'正在导入商品表…', async () => {
      const rows=await loadShopTable(workbench);
      if(rows && rows!==staleReply)setNotice('商品清单已载入 '+rows.length+' 款。「批量建计划」会自动带入已核实未建的商品。');
    },{kind:workbench?'shop':null,retry:()=>readShopTable(workbench),label:workbench?'重新读取在售商品':'重新导入商品表'});
  }
  function setting(key, value) {
    setValues(previous => ({...previous, [key]: value})); setPreview(null);
  }
  function makePreview(type) {
    if(type==='build' && !apiPreferencesReady)return;
    run('核对所选项目…', async () => {
      setPreview(null); setReceipt(null);
      const {timing, start_date, end_date, ...base} = values;
      const range = timing === 'range' ? {start_date, end_date} : {};
      const payload = type === 'build'
        ? {...base, ...range, product_ids: selected, account_ids: accountIds, budget: Number(values.budget), roi: Number(values.roi),naming:apiNames.naming}
        : {plan_ids: plans, roi: Number(target)};
      if(type==='build' && accountIds.length){
        payload.independent_account_ids=apiIndependent;
        payload.product_target_accounts=Object.fromEntries(selected.filter(id=>Array.isArray(apiTargets[id]))
          .map(id=>[id,apiTargets[id].filter(a=>accountIds.includes(a))]));
        const picks=accountIds.map(id=>accounts?.find(a=>a.id===id));
        const handles=picks.map(a=>a?.show_id?.trim().toLowerCase());
        if(picks.every((a,i)=>a?.fromLookup || batch?.accounts.some(h=>h.id.toLowerCase()===handles[i])))payload.lookup_handles=handles;
      }
      const data = await request(type === 'build' ? 'preview' : 'roi_preview', payload);
      if(type==='build' && apiSwitchKey!==currentApiSwitchKey.current)throw Error('投放开关已改变，请重新预览。');
      if (!data?.preview_id || !Array.isArray(data.rows)) throw Error('预览结果不完整，请重新核对。');
      setPreview({...data, type,channel:'api',owner:account});
      if(type==='build')setWorkflowStep('review');
    });
  }
  function submit() {
    const batch = preview;
    if(!batch || batch.channel!=='api' || channel!=='api' || batch.owner!==account)return;
    run(batch.type === 'build' ? '正在创建计划…' : '正在修改 ROI…', async () => {
      setPreview(null);
      const data = await request(batch.type === 'build' ? 'publish' : 'roi_apply', {preview_id: batch.preview_id});
      if (!Array.isArray(data?.rows)) throw Error('无法确认本批结果，请先重新扫描账户。');
      setReceipt({type: batch.type, rows: data.rows, names: new Map(batch.rows.map(row => [row.id, row.name]))});
      setScan(null); resetSelection();
      try { await refresh(); } catch (err) { throw Error('操作回执已保留。刷新失败：' + err.message); }
    });
  }
  const items = includedProducts(scan?.items || [],library.excluded), planRows = scan?.plans || [];
  const shown = items.filter(p => filter === 'all' || p.status === filter);
  const selectable = shown.filter(p => p.status === 'missing').map(p => p.id);
  const count = status => items.filter(p => status === 'all' || p.status === status).length;
  const checkedAll = selectable.length > 0 && selectable.every(id => selected.includes(id));
  const sheetSlice = sheetRows.slice(sheetPage*20, sheetPage*20+20);
  const pageSelected = sheetSlice.length > 0 && sheetSlice.every(row=>manualIds.includes(row.id));
  const shopState=sessionStatus(session.session,'shop');
  const apiBuilding=channel==='api' && tab==='build' && !!accounts && selected.length>0;
  const catalogMap=new Map([...items,...catalogRows].map(p=>[p.id,p]));
  const apiRows=selected.map(id=>catalogMap.get(id) || {id});
  const apiNames=usePlanNames(apiRows,catalogRows,{owner:account,active:active && apiBuilding,localReady:ready,shopReady:shopState.ready,reading:!!reading,call});
  const apiNamingKey=JSON.stringify(apiNames.naming);
  useEffect(()=>{setPreview(v=>v?.type==='build'?null:v);},[apiNamingKey,apiSwitchKey]);
  const buildReady = apiPreferencesReady && !!apiNames.naming && apiNames.codes.settled && accountIds.length > 0 && selected.length > 0 && Number(values.budget) > 0 && Number(values.roi) > 0
    && (values.timing !== 'range' || (values.start_date && values.end_date >= values.start_date));
  const accountNames = new Map((accounts || []).map(a => [a.id, a.name]));
  const shopLoginNeeded=!!session.session && !shopState.ready;
  const loginControl=(kind,inUse,primary=false)=>error && recovery?.kind===kind?null:session.control(kind,inUse,primary);
  function openAccountPanel(open){
    setConnecting(false);setToken('');setShop(emptyShop);setShowSettings(open);
    scrollPage.current?.scrollTo(0,0);
  }
  function reuseButton(list) {
    return <button key={list.owner} disabled={!!busy || !!reading} onClick={()=>runRead('载入已存清单…',async()=>{
      await library.catalogAction('reuse',{from_owner:list.owner});setLookupDraft(null);setManualIds([]);setScan(null);resetSelection();setReceipt(null);
    })}>{list.owner?'沿用投放户 '+list.owner+'的清单':'使用本机已读的抖店清单'}（{list.count} 款）</button>;
  }
  return <main className="qc-page page-in" ref={scrollPage} onPointerDownCapture={()=>{entryChosen.current=true;}} onKeyDownCapture={()=>{entryChosen.current=true;}}><div className="qc-body">
    <header className="uid-heading qc-heading"><span className="tool-icon"><ScanSearch size={25}/></span><div><h1>商品卡计划工作台</h1>
      <p>{tab==='build'?'按商品和所选抖音号批量创建投放计划。':tab==='roi'?'查看计划并调整目标 ROI。':'按商品 ID 核对所选抖音号的已有计划。'}</p></div>
    </header>
    <QianchuanConnection channel={channel} onChange={chooseChannel} busy={switchBusy || changing} ready={ready}
      owner={libraryOwner} webReady={!!webAccount && webState?.ready===true} webAccount={webAccount} apiAccount={account}
      compact={workflowStep!=='connect' || tab==='roi'} onExpand={()=>goStep('connect')} onNext={()=>goStep('lookup')}
      shopReady={shopState.ready} shopControl={loginControl('shop',switchBusy)} catalogCount={catalogRows.length}
      onApi={()=>openAccountPanel(!showSettings)} onWeb={loginControl('qianchuan',switchBusy)}/>
    <div hidden={!showSettings}><QianchuanOAuth active={active} visible={showSettings} ready={ready} busy={switchBusy} call={call} account={account} web={webState} webAccount={webAccount}
      onOpenSettings={()=>openAccountPanel(true)} onConnected={acceptConnection} onAccountStatus={updateAccountStatus} onGuard={accountGuard} onPending={setPendingAuth} onAccountName={setAccountName}/></div>
    <QianchuanWorkflow step={workflowStep} busy={switchBusy} roi={tab==='roi'} onStep={goStep}
      canProducts={!!batch?.sources.length} canSettings={!!lookupDraft?.rows.length || !!manualIds.length || apiBuilding}
      canReview={viewingSavedBatch || workflowStep==='review'} onRoi={()=>tab==='roi'?goStep(workflowStep):go('roi')}
      onTasks={channel!=='api'?()=>{go('build',true);setWorkflowStep(viewingSavedBatch?'review':'settings');}:null}/>
    <div hidden={tab!=='build' || channel==='api'} ref={setTaskHost}/>
    <div hidden={tab!=='build' || channel==='api'} className="qc-batch-progress-host" ref={setBatchProgressHost}/>
    {!ready && <p className="qc-alert">请从桌面工具箱打开以连接本机服务。</p>}
    {(error || busy || reading || notice) && <div ref={errorBox} className={'qc-alert'+(error?' error':'')} role={error?'alert':'status'}
      data-batch-message={(!error && Object.values(batchTasks).some(label=>task===label+'…')) || undefined}>{error || busy || reading || (recovery?.retry ? notice : <Feedback dismiss={dismissNotice}>{notice}</Feedback>)}
      {error && <Diagnostic info={diagnostic}/>}
      {recovery && (error || notice) && <div className="qc-controls">{error && recovery.kind && session.control(recovery.kind,!!busy,false,true)}
        {recovery.retry && <button disabled={!!busy || !!reading || !!session.working || (authFault && !!session.session?.login_open)} onClick={recovery.retry}>{recovery.label}</button>}</div>}</div>}
    {scan?.warnings?.map((warning, i) => <p className="qc-alert" key={i}>{String(warning)}</p>)}
    {typeof scan?.scope === 'string' && scan.scope && <p className="qc-help">{scan.scope}</p>}
    {channel==='api' && account && ['build','roi'].includes(tab) && <button disabled={!!busy||!!reading} onClick={()=>run('读取本机回执…',async()=>{
      const data=await request('local_receipts',{kind:tab});
      if(!data?.rows?.length)throw Error('当前账户暂无此类本机回执。');
      setReceipt({type:tab,rows:data.rows,names:new Map(),historical:true});
    })}>查看最近一次本机回执</button>}
    {receipt?.historical&&receipt.type===tab&&<p>历史快照仅供核对，未重新请求平台。部分成功或待核对的记录请勿重复提交。</p>}
    {receipt && receipt.type === tab && !(viewingSavedBatch && tab==='build') && <Receipt rows={receipt.rows} names={receipt.names}/>}
    {library.error && <p className="qc-alert error" role="alert">{library.error} <button onClick={library.reload}>重读本机设置</button></p>}
    {catalogOpen && active && library.loaded && <QianchuanCatalog products={catalogRows} library={library} onChange={changeExclusions} onClose={()=>setCatalogOpen(false)}/>}
    <div hidden={tab!=='scan' || workflowStep==='connect'}><QianchuanAccountLookup key={libraryOwner+'|'+library.loaded} active={active} scope={webScope} owner={libraryOwner} apiAccount={account===libraryOwner?account:''} ready={ready && library.loaded} webReady={channel!=='api' && lookupWebReady} busy={!!busy || queueWorking || taskLocked} reading={!!reading} runRead={runRead} run={run} call={call} shop={sheetRows} library={library} loadCatalog={()=>loadShopTable(true,true)} login={loginControl('qianchuan',!!busy || !!reading)} pendingAuth={pendingAuth} restoring={restoringOwner} connectForLookup={()=>openAccountPanel(true)}
      channel={channel} workflowStep={workflowStep} onWorkflowStep={step=>{if(tab==='scan')setWorkflowStep(step);}}
      onExclude={ids=>changeExclusions('exclude',ids)}
      onBatchSource={setBatchSource} onShowRepairs={()=>{go('scan');setWorkflowStep('products');}} onInvalidate={()=>{detachTask();setLookupDraft(null);setAccounts(null);setSelected([]);setWorkflowStep('lookup');}} onPrepare={prepareSelection}
      independentIds={webIndependentIds} onIndependent={changeWebIndependent}>
      <div className="qc-source-line"><span className="qc-source-icon"><Store size={21}/></span><div className="qc-source-copy"><strong>抖店在售商品</strong>
      <small>{!library.loaded?(library.error===NOT_MIGRATED?'': '正在读取本机清单…'):sheetLabel?sheetLabel+' · '+catalogRows.length+' 款'+(sheetRows.length<catalogRows.length?' · 已排除 '+(catalogRows.length-sheetRows.length)+' 款':'')+' · '+savedTime+' 更新':shopState.ready?'查漏时自动读取全部在售商品并记住清单。':'首次可用抖店登录读取全店，也可导入商品表。'}</small></div>
      <button disabled={!library.loaded || switchBusy || !!busy} onClick={()=>setCatalogOpen(true)}><Expand size={15}/>放大商品清单</button>
      {(!sheetLabel && shopLoginNeeded)?loginControl('shop',!!busy || !!reading,true):<button disabled={!library.loaded || !!busy || !!reading} onClick={()=>readShopTable(true)}><RefreshCw size={14}/>{sheetLabel?'更新在售商品':'从已登录抖店读取'}</button>}</div>
      {!sheetLabel && library.other_lists.length===1 && <div className="qc-source-other">{reuseButton(library.other_lists[0])}</div>}
      <details className="qc-source-options"><summary>更多商品来源</summary><div className="qc-source-other">
        {(sheetLabel || !shopLoginNeeded) && loginControl('shop',!!busy || !!reading)}
        <button disabled={!library.loaded || !!busy || !!reading} onClick={()=>readShopTable(false)}><Upload size={14}/>导入抖店商品表</button>
        {(sheetLabel || library.other_lists.length>1)?library.other_lists.map(reuseButton):null}
      </div><details><summary>粘贴或修改在售清单</summary><form key={libraryOwner+':'+(library.catalog?.updated_at || '')} onSubmit={e=>{
        e.preventDefault();const text=e.currentTarget.elements.products.value;
        runRead('保存本机商品清单…',async()=>{
          const rows=parseShopProducts(text);
          if(!rows.length)throw Error('请至少输入一个商品 ID。');
          const previous=new Map(catalogRows.map(row=>[row.id,row]));
          await library.catalogAction('catalog',{items:rows.map(row=>({...previous.get(row.id),...row})),label:'手动商品清单'});
          setLookupDraft(null);setManualIds([]);
          setScan(null);resetSelection();setReceipt(null);setNotice('已保存 '+rows.length+' 款商品。');
        });
      }}><label>每行一个商品 ID，可用 Tab 分隔名称<textarea name="products" rows={3} defaultValue={catalogRows.map(p=>p.id+'\t'+(p.name || '')).join('\n')}/></label>
        <button disabled={!library.loaded || !!busy || !!reading}>保存清单</button></form></details></details>
    </QianchuanAccountLookup>
      {!!sheetRows.length && workflowStep==='lookup' && <details className="qc-disclosure"><summary>查看在售清单并手动勾选商品 <small>{sheetRows.length} 款</small></summary><Table columns={[<label><Choice label="全选当前页待填写商品" disabled={!!busy} checked={pageSelected} onChange={()=>{
        const ids = sheetSlice.map(row=>row.id);
        setLookupDraft(null);setManualIds(list=>pageSelected?list.filter(id=>!ids.includes(id)):[...new Set([...list,...ids])]);
      }}/> 建计划准备</label>,'商品 ID','商品名称']}>{sheetSlice.map(row=><tr key={row.id}>
        <td><Choice label={'选择待填写商品 '+row.id} disabled={!!busy} checked={manualIds.includes(row.id)} onChange={()=>toggleManual(row.id)}/></td>
        <td>{row.id}</td><td>{row.name || '—'}</td></tr>)}</Table>
        {sheetRows.length>20 && <div className="qc-row qc-footer"><button disabled={!sheetPage} onClick={()=>setSheetPage(sheetPage-1)}>上一页</button><span>{sheetPage+1} / {Math.ceil(sheetRows.length/20)}</span><button disabled={(sheetPage+1)*20>=sheetRows.length} onClick={()=>setSheetPage(sheetPage+1)}>下一页</button></div>}</details>}
      </div>
    <div hidden={tab!=='scan' || workflowStep!=='lookup' || channel==='api'}><details className="qc-disclosure"><summary>辅助核对商品视图或计划表</summary><QianchuanFileComparison key={webScope} owner={libraryOwner} products={sheetRows} ready={ready} webReady={channel!=='api' && lookupWebReady} busy={!!busy} run={run} call={call} selected={manualIds} onSelect={toggleManual} onImport={library.refreshReview} replaceSelected={ids=>{setLookupDraft(null);setManualIds(ids);}}/></details>
      {manualIds.length>0 && <div className="qc-controls"><button onClick={()=>{setLookupDraft(null);go('build');}}>下一步：设置所选商品（{manualIds.length} 款）</button></div>}</div>
    <div hidden={tab!=='build' || channel==='api'}>
      {explicitDraft && !explicitDraft.rows.length && batch.rows.length>0 && <div className="qc-controls qc-summary">
        <small>刚才选的商品已移出新建范围。</small>
        <button disabled={!!busy || !!reading} onClick={()=>setLookupDraft({owner:batch.owner,authors:batch.authors,rows:batch.rows})}>
          选入本批全部可新建商品（{batch.rows.length} 款）</button></div>}
      <QianchuanPrepare key={'prepare:'+webScope} onRestoreProducts={ids=>{
        const available=new Set(sheetRows.map(p=>p.id));
        if(!ids.every(id=>available.has(id)))throw Error('当前商品清单未包含全部草稿商品，请刷新商品清单并核对排除项。');
        setLookupDraft(null);setManualIds(ids);
      }} jobState={jobState} requiredOwner={lookupDraft?.owner || libraryOwner} sessionOwner={webAccount} goScan={()=>goStep('products')} login={loginControl('qianchuan',!!busy)} products={lookupDraft?.rows || sheetRows} catalogProducts={catalogRows} selected={lookupDraft ? lookupDraft.rows.filter(row=>!library.excluded.has(row.id)).map(row=>row.id):manualIds} lookupAuthors={prepareAuthors}
        channel="web" preparationStep={workflowStep==='review'?'review':'settings'} onPreparationStep={setWorkflowStep}
        showSource={!manualIds.length && !lookupDraft?.rows.length} source={batch} reading={!!reading} apiRosterOwner="" campaignPreferences={library.campaignPreferences} progressHost={batchProgressHost}
        viewingSavedBatch={viewingSavedBatch} independentIds={webIndependentIds} onIndependent={changeWebIndependent}
        taskFocus={taskFocus} taskHost={taskHost} onSelectTask={selectBatch} onTaskWorking={setQueueWorking} onTaskLock={setTaskLocked}
        webChecking={session.loading || sessionStatus(session.session,'qianchuan').pending}
        onImportCatalog={()=>readShopTable(false)} onReadCatalog={()=>readShopTable(true)} onConnect={()=>openAccountPanel(true)}
        onAuthors={ids=>{detachTask();library.remember('authors',ids);}} reuse={!sheetLabel && library.other_lists.map(reuseButton)}
        active={active && tab==='build' && channel!=='api'} localReady={ready} shopReady={shopState.ready} ready={channel!=='api' && (lookupDraft?lookupWebReady && (!lookupDraft.owner || webAccount===lookupDraft.owner):webReady)} busy={!!busy} run={run} call={call} onDraft={()=>setDraftRevision(v=>v+1)}/>
      <QianchuanWebReceipts key={'receipts:'+webScope} owner={libraryOwner} active={active && channel!=='api' && tab==='build'} localReady={ready} ready={channel!=='api' && lookupWebReady} busy={!!busy} run={run} call={call} revision={draftRevision}
        compact={viewingSavedBatch}/></div>
    <div hidden={tab!=='roi' || channel==='api'}><QianchuanWebRoi key={webScope} owner={libraryOwner} login={loginControl('qianchuan',!!busy)} ready={channel!=='api' && webReady} busy={!!busy} call={call} run={run}/>
      <details className="qc-disclosure"><summary>记录已在后台手动修改的 ROI</summary><QianchuanManualRoi key={webScope} active={active && tab==='roi'} ready={ready} busy={!!busy} call={call} run={run}/></details></div>
    {channel==='api' && !pendingAuth && !showSettings && <details className="qc-disclosure" open={connecting} onToggle={event=>{
      const open=event.currentTarget.open;setConnecting(open);if(!open){setToken('');setShop(emptyShop);}
    }}><summary>高级接入方式</summary>
      {connecting && <form onSubmit={connect} className="qc-controls">
        <label>广告账户 ID<input value={adv} onChange={e => setAdv(e.target.value)} inputMode="numeric" autoComplete="off" required/></label>
        <label>其他同店广告账户 ID（可选）<input value={compare} onChange={e => setCompare(e.target.value)} placeholder="仅查重，多个 ID 用逗号或空格隔开"/></label>
        <label>授权令牌<input type="password" value={token} onChange={e => setToken(e.target.value)} autoComplete="new-password" spellCheck="false" required/></label>
        <details className="qc-shop-auth"><summary>抖店在售目录（可选）</summary><p>连接本店的抖店开放平台应用后，每次查漏都会同步完整在售目录。</p>
          <div className="qc-controls">{[['app_key','抖店应用 Key'],['app_secret','抖店应用 Secret'],['token','抖店授权令牌']].map(([key,label])=>
            <label key={key}>{label}<input value={shop[key]} type={key==='app_key'?'text':'password'} spellCheck="false" autoComplete={key==='app_key'?'off':'new-password'} onChange={e=>setShop({...shop,[key]:e.target.value})}/></label>)}</div></details>
        <button className="qc-primary" disabled={!ready || !!busy || switchBusy || !adv.trim() || !token.trim()}>连接账户</button></form>}
    </details>}
    {channel==='api' && tab==='build' && !apiBuilding && !receipt && <section className="qc-card" aria-label="API 建计划准备"><h2>4 · 设置计划 · 开放平台 API</h2>
      {lookupDraft?.rows.length?<><p className="qc-help">已带入 {lookupDraft.rows.length} 款商品 · {lookupDraft.authors.map(a=>a.name || a.id).join('、')}。</p>
        <p className="qc-help">API 支持预算、ROI、AIGC、佣金与主页视频；智能优惠券和达人联投开关请切换为千川网页登录设置。</p>
        <div className="qc-api-next"><button disabled={!!busy} onClick={()=>goStep('products')}>上一步：选择处理商品</button>
          {account===lookupDraft.owner?<button className="qc-primary" disabled={!!busy || !!reading} onClick={()=>loadAccounts(true)}>读取所选号并继续设置</button>:
            <button className="qc-primary" disabled={switchBusy} onClick={()=>openAccountPanel(true)}>连接 API 投放户</button>}</div></>:
        <p>先在第 2 步选定需要新建计划的商品。<button onClick={()=>goStep(batch?.sources.length?'products':'lookup')}>返回选择商品</button></p>}
    </section>}
    {channel==='api' && account && <section className="qc-api-flow" aria-label="开放平台 API 操作">
    <fieldset disabled={!!busy || !!reading} className="qc-fieldset">
    {tab === 'scan' && workflowStep==='lookup' && <details className="qc-disclosure"><summary>辅助工具：核对商城覆盖</summary>
      <div className="qc-counters">{Object.entries(filters).map(([key,label]) => <button key={key} aria-pressed={filter === key} onClick={() => setFilter(key)}>
        <span>{label}</span><strong>{scan ? count(key) : '—'}</strong></button>)}</div>
      <section className="qc-card"><div className="qc-row"><h2>商品覆盖情况</h2><button onClick={scanAgain}><ScanSearch size={16}/>核对商城覆盖</button></div>
        <Table columns={[<Choice label="全选当前可建商品" checked={checkedAll} disabled={!selectable.length} onChange={() => pick(checkedAll ? selected.filter(id => !selectable.includes(id)) : [...new Set([...selected,...selectable])])}/>, '商品', '计划状态', '计划 ID / 核对说明']}
          empty={!shown.length && (scan ? '此筛选下没有商品。' : '点击「核对商城覆盖」读取当前投放账户的商品和计划。')}>
          {shown.map(p => <tr key={p.id}><td><Choice label={'选择商品 '+p.name} checked={selected.includes(p.id)} disabled={p.status !== 'missing'} onChange={() => pick(toggle(selected,p.id))}/></td>
            <td>{p.name}<small>{p.id}</small></td><td>{filters[p.status] || '待核对'}</td><td>{p.reason || '—'}<small>{(p.plan_ids || []).join('、')}</small></td></tr>)}</Table>
        <div className="qc-row qc-footer"><span>已选 {selected.length} 款</span><button disabled={!selected.length} onClick={loadAccounts}>批量建计划 <ChevronRight size={15}/></button></div>
      </section></details>}
    {apiBuilding && workflowStep!=='review' && <>
      <section className="qc-card"><div className="qc-row"><h2>4 · 设置计划 · 开放平台 API · {selected.length} 款</h2><button disabled={!apiPreferencesReady} onClick={() => run('保存常用设置…',async () => {
        const data = await request('save_template',{...values,account_ids:accountIds,independent_account_ids:apiIndependent});
        setSavedTemplate(data.template);
        setNotice('当前广告账户的投放设置和所选抖音号已保存。');
      })}>保存为常用设置</button></div>
      <div className="qc-controls">{[['budget','每条日预算（元）'],['roi','综合营销 ROI 目标']].map(([key,label]) =>
        <label key={key}>{label}<input type="number" min="0" step="any" value={values[key]} onChange={e => setting(key,e.target.value)}/></label>)}
        <label>投放日期<select aria-label="投放日期" value={values.timing} onChange={e=>setting('timing',e.target.value)}><option value="long">长期投放</option><option value="range">指定日期</option></select></label>
        {values.timing==='range' && [['start_date','开始日期'],['end_date','结束日期']].map(([key,label])=><label key={key}>{label}<input type="date" value={values[key]} onChange={e=>setting(key,e.target.value)}/></label>)}</div>
      <div className="qc-feature-controls">{apiSwitches.map(([field,key,label])=><fieldset key={key} disabled={!apiPreferencesReady}><legend>{label}</legend>
        {[['keep',(typeof savedTemplate?.[field]==='boolean'?'沿用模板':'沿用默认')+'（'+(template[field]?'开启':'关闭')+'）'],['on','开启'],['off','关闭']].map(([choice,text])=>
          <label key={choice}><input type="radio" name={'qc-api-'+key} checked={apiPreferencesReady && (apiPreferences.values[key] || 'keep')===choice}
            onChange={()=>{apiPreferences.change(key,choice);setPreview(null);}}/>{text}</label>)}</fieldset>)}</div>
      <p className="qc-help qc-summary">这两项与千川网页登录共用本户选择。智能优惠券与达人联投请在千川网页登录设置。</p>
      {apiPreferencesReady && apiPreferences.error && <p className="qc-alert" role="alert">本次选择未能保存。{apiPreferences.error} <button type="button" onClick={apiPreferences.retry}>重试保存</button></p>}
      {Object.entries(settingNames).map(([key,label]) => <label className="qc-check" key={key}><Choice label={label} checked={values[key]} onChange={() => setting(key,!values[key])}/>{label}</label>)}</section>
      <section className="qc-card"><QianchuanNames rows={apiRows} names={apiNames}/></section>
      <section className="qc-card"><div className="qc-row"><h2>参与投放的抖音号</h2><button disabled={!accounts.length} onClick={() => chooseApiAccounts(accountIds.length === accounts.length ? [] : accounts.map(a => a.id))}>{accountIds.length && accountIds.length === accounts.length ? '取消全选' : '全选抖音号'}</button></div>
        {!accounts.length && <p>当前所选商品没有可读取的授权抖音号。</p>}
        {accounts.map(a => <label key={a.id} className="qc-check"><Choice label={'选择抖音号 '+a.name} checked={accountIds.includes(a.id)} onChange={() => chooseApiAccounts(toggle(accountIds,a.id))}/>
          <span>{a.name} <small>{a.id}</small></span><span className="qc-tag">{a.mall ? '可投商城' : '授权账号'}</span>{Array.isArray(a.eligible) && <small>适用 {a.eligible.length} 款</small>}</label>)}
        <QianchuanPlanGrouping accounts={accounts.filter(a=>accountIds.includes(a.id))} independentIds={apiIndependent}
          onChange={ids=>{setApiIndependent(ids);setPreview(null);}}/>
        <div className="qc-footer qc-row"><button onClick={()=>goStep('products')}>上一步：选择处理商品</button><span>已选 {accountIds.length} 个账号</span><button className="qc-primary" disabled={!buildReady} onClick={() => makePreview('build')}>下一步：核对并执行</button></div>
        {!buildReady && <p className="qc-help">请先填写预算、ROI，选择抖音号并完成计划命名。下一步只核对视频和生成预览，确认后才会发布。</p>}
      </section></>}
    {tab === 'roi' && <section className="qc-card"><div className="qc-row"><h2>已建计划</h2><button onClick={scanAgain}><RefreshCw size={15}/>刷新计划</button></div>
      <div className="qc-controls"><label>新的目标 ROI<input type="number" min="0" step="any" value={target} onChange={e => {setTarget(e.target.value);setPreview(null);}}/></label>
        <button className="qc-primary" disabled={!plans.length || !(Number(target)>0)} onClick={() => makePreview('roi')}>预览调整（{plans.length}）</button></div>
      <Table columns={[<Choice label="全选计划" checked={planRows.length > 0 && plans.length === planRows.length} onChange={() => {setPlans(plans.length === planRows.length ? [] : planRows.map(p => p.id));setPreview(null);}}/>, '计划', '状态', '日预算（元）', '当前 ROI', '修改冷却']}
        empty={!planRows.length && (scan ? '当前账户没有可读取的计划。' : '点击「刷新计划」读取账户计划。')}>
        {planRows.map(p => <tr key={p.id}><td><Choice label={'选择计划 '+p.name} checked={plans.includes(p.id)} onChange={() => {setPlans(toggle(plans,p.id));setPreview(null);}}/></td>
          <td>{p.name}<small>{p.id}</small></td><td>{statusNames[p.status] || p.status || '待核对'}{p.pause_pending && <button onClick={() => run('重试暂停已有计划…',async () => {
            setPreview(null);
            const data=await request('pause_retry',{plan_id:p.id});
            setReceipt({type:'roi',rows:data.rows,names:new Map([[p.id,p.name]])});await refresh();
          })} aria-label={'重试暂停 '+p.name}>重试暂停</button>}</td><td>{money(p.budget)}</td><td>{p.roi ?? '—'}</td>
          <td title={String(p.unlock_at || '')}>{cooldown(p,now,scan.time)}</td></tr>)}</Table>
    </section>}
    {preview && preview.type === tab && (tab!=='build' || workflowStep==='review') && <section className="qc-card qc-preview"><div className="qc-row"><h2>{tab === 'build' ? '5 · 批量建计划 · 开放平台 API' : 'ROI 调整预览'}</h2>
      <strong>{tab === 'build' ? '开启计划起始日预算合计 ¥' + money(preview.daily_total) : '目标 ROI '+target}</strong></div>
      {tab==='build' && <p className="qc-help qc-summary">每条日预算 ¥{money(values.budget)} · 综合营销 ROI {values.roi} · {values.commission?'含达人佣金':'基础投放'} · {values.timing==='range'?values.start_date+' 至 '+values.end_date:'长期投放'} · AIGC {values.aigc?'开启':'关闭'}。{values.pause_when_empty?'无可选视频的计划会在取得计划 ID 后请求暂停。暂停未确认时可能仍在投放，可在计划列表重试。':''}</p>}
      {tab==='build' && <p className="qc-help qc-summary">本批全部新建计划起始日预算合计 ¥{money(preview.created_daily_total)}，含建后暂停的计划。本次提交勾选的抖音号。当前开放平台连接未提供达人联投开关，请在千川后台核对达人联投和智能追加预算。</p>}
      {tab==='build' && <p className="qc-alert">查漏已比对乘方和全域商品计划。若该商品仍在跑标准推广或随心推，请先在千川核对受影响的订单。发布后，冲突的标准计划会暂停，冲突的随心推订单会终止且无法恢复。</p>}
      <Table columns={tab === 'build' ? ['商品', '抖音号', '视频数', '提交结果', '原因'] : ['计划', '当前 ROI → 目标 ROI', '提交结果', '原因']}>
        {preview.rows.map((row,i) => <tr key={i}><td>{row.name || row.id}<small>{row.id}</small>{row.plan_name && <small>计划名称　{row.plan_name}</small>}</td>{tab === 'build' ? <><td>{(row.accounts || []).map(id => accountNames.get(id) || id).join('、') || '—'}</td><td>{row.videos ?? '未核对'}</td></> : <td>{row.old ?? '未确认'} → {target}</td>}
          <td>{actionNames[row.action] || row.action}</td><td>{row.reason || '—'}</td></tr>)}</Table>
      <div className="qc-row qc-footer"><button onClick={() => {setPreview(null);if(tab==='build')setWorkflowStep('settings');}}>上一步：修改设置</button><button className="qc-primary" disabled={!preview.rows.some(row => (tab === 'build' ? ['active','pause'] : ['change']).includes(row.action))} onClick={submit}><Check size={15}/>{tab === 'build' ? '确认通过 API 创建计划' : '确认修改 ROI'}</button></div>
    </section>}</fieldset></section>}
  </div></main>;
}
