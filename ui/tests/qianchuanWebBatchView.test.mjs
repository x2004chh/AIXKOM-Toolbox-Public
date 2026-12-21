import assert from 'node:assert/strict';
import {after,before,test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdir,mkdtemp,rm} from 'node:fs/promises';
import {homedir,tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';

const ui=fileURLToPath(new URL('../',import.meta.url));
const require=createRequire(import.meta.url);
const bundled=path.join(homedir(),'.cache','codex-runtimes','codex-primary-runtime','dependencies','node','node_modules','playwright-core');
const playwright=[process.env.PLAYWRIGHT_MODULE,'playwright','playwright-core',bundled].filter(Boolean).find(id=>{
  try{return !!require.resolve(id);}catch{return false;}
});
const owner='88888888',batchId='offline-batch',stoppedId='item-62';
const entryUrl='/src/__isolated_batch_ui.jsx',entryPath=path.join(ui,entryUrl.slice(1)).replaceAll('\\','/');
const entry=`
import React from 'react';
import {createRoot} from 'react-dom/client';
import QianchuanWebBatch from './QianchuanWebBatch';
import Qianchuan from './Qianchuan';
import useQianchuanTaskFocus from './useQianchuanTaskFocus';
import './style.css';
import './qianchuan.css';
let batch=window.sample;
window.calls=[];
window.setFixtureActivity=activity=>{batch={...batch,activity};};
async function call(service,action,payload){
  if(service!=='qianchuan_workbench_batch')throw Error('Unexpected service '+service);
  window.calls.push({action,payload});
  if(action==='preview')batch=window.prepared;
  if(action==='prioritize'){
    const [id]=payload.item_ids;
    const found=batch.rows.find(row=>row.item_id===id);
    batch={...batch,last_stop_item_id:'',rows:[found,...batch.rows.filter(row=>row!==found)]};
  }
  return {ok:true,data:structuredClone(batch)};
}
function run(_label,fn){return fn().catch(error=>{window.fixtureError=String(error);});}
function ArchiveHarness(){
  const [owner,setOwner]=React.useState('88888888'),[busy,setBusy]=React.useState(false),[control,setControl]=React.useState(false);
  const [connected,setConnected]=React.useState(true),[drafts,setDrafts]=React.useState({'88888888':'A_NEW','99999999':'B_NEW'});
  const {focus,select}=useQianchuanTaskFocus(owner);
  const sample=window.archiveSeed;
  if(!window.archiveDb){
    window.archiveDb=Object.fromEntries(sample.map(b=>[b.batch_id,structuredClone(b)]));
    window.endCurrent=()=>Object.assign(window.archiveDb.A100,{activity:null,paused:true,pause_requested:false});
  }
  const api=React.useCallback(async(_service,action,payload)=>{
    const db=window.archiveDb;
    window.calls.push({service:_service,action,payload});
    const ok=data=>({ok:true,data:structuredClone(data)});
    if(_service!=='qianchuan_workbench_batch'){
      if(_service==='qianchuan_background_session')return ok({kind:'dedicated',account_id:'88888888',ready:{qianchuan:true},configured:{qianchuan:true}});
      if(_service==='qianchuan')return ok({connected:false});
      if(_service==='qianchuan_batch_accounts')return ok({state:'idle'});
      if(_service==='qianchuan_local_oauth')return ok({phase:'idle'});
      if(_service==='qianchuan_workbench_lookup' && action==='accounts')return ok({accounts:[{id:'original-A',name:'A 原账号'},{id:'A-third',name:'第三个号'}]});
      if(_service==='qianchuan_lookup_settings'){
        if(action==='authors')window.fullAuthors=payload.authors;
        return ok({authors:window.fullAuthors || ['original-A'],product_ids:[],excluded_products:[],other_lists:[]});
      }
      if(_service==='qianchuan_workbench_receipt')return ok({rows:[]});
      if(_service==='qianchuan_existing_plan')return ok(null);
      throw Error('unexpected service '+_service+'/'+action);
    }
    if(action==='archives')return ok({archives:Object.values(db).map(b=>({...b,total:b.rows.length,rows:undefined}))});
    if(action==='preview'){
      const who=payload.advertiser_id,id='preview-'+who;
      const origin=window.archiveSeed.find(b=>b.account_id===who);
      const p=payload.product_ids[0],handles=payload.account_ids;
      db[id]={...origin,batch_id:id,title:'新预览 '+handles.join('、'),started:false,archived:false,activity:null,paused:false,pause_requested:false,
        account_ids:handles,budget:payload.budget,roi:payload.roi,published_count:0,held_count:0,failed_count:0,receipt_pending_count:0,
        submission_evidence_count:0,conflict_count:0,remaining_count:1,remaining_with_conflicts_count:1,publishable_count:1,
        daily_budget_total:String(payload.budget),can_publish:true,can_resume:false,last_run:null,rows:[{product_id:p,item_id:id+'-item',
          status:'ready',account_ids:handles,plan_name:'NEW 26.12.01',has_submission_evidence:false,blocked_by_receipt:false}]};
      return ok(db[id]);
    }
    const selected=payload.batch_id?db[payload.batch_id]:Object.values(db).find(b=>b.account_id===payload.advertiser_id && !b.archived);
    if(!selected || selected.account_id!==payload.advertiser_id)throw Error('wrong task or owner');
    if(action==='status')return ok(selected);
    if(action==='archive')Object.assign(selected,{archived:true,pause_requested:!!selected.activity,paused:!selected.activity});
    else if(action==='restore'){if(selected.activity)throw Error('unsafe pause');Object.assign(selected,{archived:false,pause_requested:false,paused:false});}
    else if(action==='rename_archive')selected.title=payload.title;
    else if(action!=='publish_remaining')throw Error('unexpected action '+action);
    return ok(selected);
  },[]);
  if(window.fullApp)return <div className={'app '+window.mode}><Qianchuan active ready call={api}/></div>;
  return <div className={'app '+window.mode}><main className="qc-page"><div className="qc-body">
    <button disabled={busy || control} onClick={()=>setOwner('88888888')}>切换户 A</button><button disabled={busy || control} onClick={()=>setOwner('99999999')}>切换户 B</button>
    <button onClick={()=>setConnected(v=>!v)}>切换网页登录状态</button>
    {focus.mode==='new' && <label>新任务投放号<input value={drafts[owner]} onChange={e=>setDrafts({...drafts,[owner]:e.target.value})}/></label>}
    <QianchuanWebBatch key={owner} visible={focus.mode==='new'} active ready={connected} localReady readReady={connected} busy={false}
      run={run} call={api} requiredOwner={owner} accountId={owner} webOwner={connected?owner:''} taskFocus={focus} onSelectTask={select} onTaskWorking={setBusy} onTaskLock={setControl}
      common={{budget:500,roi:6,account_ids:[drafts[owner]]}} productIds={['2000000000000031567']} productAccounts={{'2000000000000031567':[drafts[owner]]}} initialTargets={[]} valid/>
  </div></main></div>;
}
createRoot(document.querySelector('#root')).render(window.archiveSeed?<ArchiveHarness/>:<div className={'app '+window.mode}>
  <main className="qc-page"><div className="qc-body">
  <QianchuanWebBatch visible active ready={window.connected} localReady readReady={window.connected} busy={false}
    run={run} call={call} productIds={window.targets?.map(r=>r.product_id) || []} common={window.settings || {}} productAccounts={{}}
    initialTargets={window.targets} productNames={new Map(window.names || [])} valid accountId={batch.account_id} requiredOwner={batch.account_id}/>
  </div></main></div>);
`;
let server,browser,cache,baseUrl;
before(async()=>{
  if(!playwright)return;
  cache=await mkdtemp(path.join(tmpdir(),'qc-batch-view-'));
  server=await createServer({root:ui,configFile:false,cacheDir:cache,logLevel:'error',server:{host:'127.0.0.1',port:0},plugins:[{
    name:'isolated-qc-batch',enforce:'pre',
    resolveId(id){if(id===entryUrl || id===entryPath)return entryPath;},
    load(id){if(id===entryPath)return entry;},
    configureServer(vite){vite.middlewares.use('/fixture',(_,res)=>{
      res.setHeader('content-type','text/html; charset=utf-8');
      res.end('<!doctype html><html lang="zh-CN"><meta charset="utf-8"><div id="root"></div><script type="module" src="'+entryUrl+'"></script></html>');
    });}
  }]});
  await server.listen();
  baseUrl='http://127.0.0.1:'+server.httpServer.address().port;
  const installedChrome=path.join(process.env.ProgramFiles || '', 'Google','Chrome','Application','chrome.exe');
  const executablePath=process.env.CHROMIUM_EXECUTABLE || (existsSync(installedChrome)?installedChrome:undefined);
  browser=await require(playwright).chromium.launch({headless:true,executablePath});
});
after(async()=>{
  await browser?.close();
  await server?.close();
  if(cache)await rm(cache,{recursive:true,force:true,maxRetries:2});
});
const offline=(title,fn)=>test(title,{skip:playwright?false:'Requires local Playwright and Chromium'},fn);

function fixture(){
  const rows=Array.from({length:106},(_,i)=>{
    const status=i<33?'published':i===33?'delivery_conflict':i<44?'product_failed':i===62?'needs_draft':'ready';
    return {item_id:'item-'+i,product_id:String(3800000000000000000n+BigInt(i)),account_ids:['handle-a','handle-b'],status,
      has_submission_evidence:i<33,plan_id:i<33?String(800000+i):'',merchant_excluded:false,
      plan_name:i===62?'058026 26.12.01':'S'+i+' 26.12.01',message:i===62?'抖音号候选分页没有刷新。':''};
  });
  return {batch_id:batchId,account_id:owner,rows,started:true,account_ids:['handle-a','handle-b'],independent_account_ids:[],
    budget:'300',roi:'7.99',can_resume:true,can_retry_failed:true,can_publish_remaining:true,can_resolve_conflicts:true,
    publishable_count:62,failed_count:10,receipt_pending_count:0,submission_evidence_count:33,conflict_count:1,
    remaining_count:72,remaining_with_conflicts_count:73,daily_budget_total:'18600',retry_daily_budget_total:'3000',
    conflict_daily_budget_total:'300',last_stop_item_id:stoppedId};
}
async function pageFor(t,sample=fixture(),{mode='light',connected=true}={}){
  const context=await browser.newContext({serviceWorkers:'block',viewport:{width:1140,height:950}});
  t.after(()=>context.close());
  await context.route('**/*',route=>route.request().url().startsWith(baseUrl+'/')?route.continue():route.abort());
  await context.addInitScript(values=>Object.assign(window,values),{sample,mode,connected});
  const page=await context.newPage();
  const errors=[];
  page.on('pageerror',error=>errors.push(error.message));
  page.on('response',response=>{if(response.status()>=400)errors.push(response.status()+' '+response.url());});
  page.setDefaultTimeout(6000);
  await page.goto(baseUrl+'/fixture');
  try{await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();}
  catch(error){throw Error(errors.join('\n') || await page.locator('body').innerText() || error.message);}
  return page;
}
const writes=page=>page.evaluate(()=>window.calls.filter(c=>c.action!=='status'));

offline('当前动作展示实际账号、选项和已核实的视频数量，换款与重试不沿用前一步，回执前不涨发布进度',async t=>{
  const baseTime=Date.UTC(2026,11,1,1,15,0)/1000;
  const video={phase:'selecting_video',detail:{account_id:'actor-a',account_name:'样例',current:3,total:4,loaded:4,selected:2,page:1}};
  const steps=[{phase:'preparing_draft'},{phase:'opening_product'},
    {phase:'adding_account',detail:{account_id:'actor-a',account_name:'样例',current:1,total:2}},
    {phase:'setting_option',detail:{label:'智能优惠券',value:false}},{phase:'filling_field',detail:{label:'综合营销 ROI',value:'7.99'}},
    {phase:'opening_videos',detail:{account_id:'actor-a'}},video].map((s,i)=>({...s,at:baseTime+i}));
  for(const mode of ['light','dark']){
    const sample=fixture(),row=sample.rows[62],another=sample.rows[63];
    another.product_id=row.product_id;
    sample.activity={...video,item_id:row.item_id,product_id:row.product_id,steps,position:2,total:10};
    const page=await pageFor(t,sample,{mode});
    const box=page.locator('.qc-current-step'),current=box.getByRole('status'),history=box.locator('details');
    assert.match(await current.innerText(),/正在勾选主页视频.*样例（@actor-a）.*第 3 \/ 4 条视频.*已加载 4 条视频.*已核实选中 2 条视频/s);
    await history.locator('summary').focus();await page.keyboard.press('Enter');
    const recorded=history.getByRole('listitem');
    assert.equal(await recorded.count(),7);assert.match(await recorded.first().innerText(),/09:15:06.*勾选主页视频/s);
    assert.match(await history.innerText(),/设置智能优惠券.*目标值 关闭/s);assert.match(await history.innerText(),/填写综合营销 ROI.*填入值 7\.99/s);
    assert.doesNotMatch(await history.innerText(),/提交计划|已完成/);
    if(process.env.QC_STEP_QA_SHOTS){
      await mkdir(process.env.QC_STEP_QA_SHOTS,{recursive:true});
      await box.screenshot({path:path.join(process.env.QC_STEP_QA_SHOTS,'current-actions-'+mode+'.png'),animations:'disabled'});
    }
    await page.locator('summary').filter({hasText:'投放设置与批次管理'}).click();
    const update=async (row,phase,detail,steps,round=0)=>{
      await page.evaluate(a=>window.setFixtureActivity(a),{item_id:row.item_id,product_id:row.product_id,phase,detail,steps,retry_round:round,position:1,total:10});
      await page.getByRole('button',{name:'刷新本批进度'}).click();
    };
    await update(another,'adding_account',{account_id:'actor-b',current:1,total:1},[{phase:'adding_account',detail:{account_id:'actor-b'},at:baseTime+8}],1);
    await current.getByText('正在添加抖音号').waitFor();assert.match(await current.innerText(),/@actor-b/);
    assert.doesNotMatch(await current.innerText(),/actor-a|已加载|已核实选中/);assert.equal(await history.getAttribute('open'),null);
    await history.locator('summary').click();assert.equal(await recorded.count(),1);
    await update(another,'submitting',{},[{phase:'submitting',at:baseTime+18}],2);
    await current.getByText('正在提交计划').waitFor();
    assert.equal(await history.getAttribute('open'),null);assert.doesNotMatch(await current.innerText(),/actor-b/);
    await update(another,'confirming_conflict',{label:'取消投放互斥，保留本款草稿'},[{phase:'confirming_conflict',at:baseTime+19}],2);
    await current.getByText('取消投放互斥，保留本款草稿',{exact:true}).waitFor();
    await update(another,'checking_receipt',{},[{phase:'submitting',at:baseTime+18},{phase:'checking_receipt',at:baseTime+19}],2);
    await current.getByText('正在读取官方发布回执').waitFor();
    assert.equal(await page.getByRole('progressbar',{name:'本批已发布进度'}).getAttribute('value'),'33');
    await update(another,'checking_pause',{},[{phase:'pausing_plan',at:baseTime+22},{phase:'checking_pause',at:baseTime+23}],2);
    await current.getByText('正在核对官方暂停状态').waitFor();
    await update(another,'closing_materials',undefined,undefined);
    await current.getByText('正在关闭素材面板').waitFor();assert.equal(await history.count(),0);
    assert.deepEqual(await writes(page),[]);
  }
});

function archiveSamples(){
  const make=(id,account,actor,total,published)=>({...fixture(),batch_id:id,account_id:account,title:id==='A100'?'夏季商品 100 条':'原有预览 B',account_ids:[actor],
    created_at:1796054400,started:published>0,archived:false,pause_requested:false,paused:false,independent_account_ids:[],
    published_count:published,remaining_count:total-published,remaining_with_conflicts_count:total-published,publishable_count:total-published,
    failed_count:0,conflict_count:0,receipt_pending_count:0,held_count:0,submission_evidence_count:published,last_stop_item_id:'',
    daily_budget_total:String((total-published)*300),can_retry_failed:false,can_resolve_conflicts:false,
    rows:Array.from({length:total},(_,i)=>({item_id:id+i,product_id:String(3800000000000000000n+BigInt(i)),account_ids:[actor],
      status:i<published?'published':'ready',has_submission_evidence:i<published,blocked_by_receipt:false,plan_name:'S'+i+' 26.12.01',plan_id:i<published?'00'+(50000+i):'',
      guidance:{cause:'已核对商品和当前账号。',effect:'本条保留原记录。',solution:'在当前任务查看核对结果。',retry_policy:'以本条回执为准。'}}))});
  const a=make('A100','88888888','original-A',100,50),b=make('B4','99999999','original-B',4,0);
  a.activity={phase:'checking_product',position:51,total:100,item_id:a.rows[50].item_id,product_id:a.rows[50].product_id};
  b.can_publish=true;b.can_resume=false;
  return [a,b];
}
async function archivePage(t,{active=true,mode='light',fullApp=false}={}){
  const context=await browser.newContext({serviceWorkers:'block',viewport:{width:1180,height:980}});
  t.after(()=>context.close());
  await context.route('**/*',r=>r.request().url().startsWith(baseUrl+'/')?r.continue():r.abort());
  const seed=archiveSamples();if(!active)seed[0].activity=null;
  await context.addInitScript(values=>{
    Object.assign(window,values);
    const key='qc-workbench-task:88888888';
    if(localStorage.getItem(key)===null)localStorage.setItem(key,JSON.stringify({owner:'88888888',mode:'saved',id:'A100'}));
  },{archiveSeed:seed,mode,sample:{},fullApp});
  const page=await context.newPage();
  const faults=[];page.on('pageerror',e=>faults.push(e.message));t.after(()=>assert.deepEqual(faults,[]));
  page.setDefaultTimeout(6500);await page.goto(baseUrl+'/fixture');
  await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();return page;
}
const archiveDialog=p=>p.getByRole('dialog',{name:'任务存档'});
const archiveEntry=(p,title)=>archiveDialog(p).getByRole('listitem').filter({has:p.getByText(title,{exact:true})});
async function archiveShot(locator,name){
  if(!process.env.QC_ARCHIVE_UI_SHOTS)return;
  await mkdir(process.env.QC_ARCHIVE_UI_SHOTS,{recursive:true});
  await locator.screenshot({path:path.join(process.env.QC_ARCHIVE_UI_SHOTS,name+'.png'),animations:'disabled'});
}

offline('暂停 100 条任务中的第 51 条后再切户：原有 50 条计划、当前选号、新预览分别保存，切回仅恢复选定档案',async t=>{
  const page=await archivePage(t),published=page.getByRole('progressbar',{name:'本批已发布进度'});
  assert.equal(await published.getAttribute('value'),'50');
  await page.getByRole('button',{name:'暂停并存档'}).click();
  await page.getByText('正在完成当前商品，随后暂停本地队列。已建计划保持原状态。').waitFor();
  assert.equal(await page.getByRole('button',{name:'新建任务'}).isDisabled(),true);
  assert.equal(await page.getByRole('button',{name:'切换户 B'}).isDisabled(),true);
  await page.evaluate(()=>window.endCurrent());
  await page.getByText('任务已暂停并存档',{exact:true}).waitFor();
  await page.getByRole('button',{name:'新建任务'}).click();
  await page.getByLabel('新任务投放号').fill('A-third');
  await page.getByRole('button',{name:'切换户 B'}).click();
  assert.equal(await page.getByRole('progressbar').count(),0);
  await page.getByLabel('新任务投放号').fill('B-new');
  await page.getByRole('button',{name:'预览整批发布'}).click();
  await page.getByRole('heading',{name:'新预览 B-new'}).waitFor();
  await page.getByRole('button',{name:'任务存档',exact:true}).click();
  const a=archiveEntry(page,'夏季商品 100 条');
  assert.match(await a.innerText(),/已发布 50 \/ 100/);
  assert.equal(await a.getByRole('button',{name:'恢复',exact:true}).count(),0);
  await archiveShot(archiveDialog(page),'archives-light');
  await a.getByRole('button',{name:'查看',exact:true}).click();
  await archiveDialog(page).getByText('切回投放户 88888888 后可恢复此任务。').waitFor();
  const first=archiveDialog(page).getByRole('row').nth(1);
  await first.getByText('原因与处理').click();assert.match(await first.innerText(),/已核对商品和当前账号/);assert.match(await first.innerText(),/解决办法/);
  await archiveShot(archiveDialog(page),'archive-guidance-light');
  await archiveDialog(page).getByRole('button',{name:'关闭任务存档'}).click();
  await page.getByRole('button',{name:'切换户 A'}).click();
  assert.equal(await page.getByLabel('新任务投放号').inputValue(),'A-third');assert.equal(await page.getByRole('progressbar').count(),0);
  await page.getByRole('button',{name:'任务存档',exact:true}).click();
  await archiveDialog(page).getByRole('combobox',{name:'按投放户筛选'}).selectOption('88888888');
  await archiveDialog(page).getByRole('searchbox').fill('original-A');
  assert.equal(await archiveDialog(page).getByRole('listitem').count(),1);
  await a.getByRole('button',{name:'改名'}).click();await a.getByLabel('任务名称').fill('十二月未建清单');
  await a.getByRole('button',{name:'保存名称'}).click();
  await archiveEntry(page,'十二月未建清单').getByRole('button',{name:'恢复',exact:true}).click();
  await page.getByRole('heading',{name:'十二月未建清单'}).waitFor();
  assert.equal(await published.getAttribute('value'),'50');assert.equal(await published.getAttribute('max'),'100');
  assert.match(await page.locator('.qc-batch-service').innerText(),/执行通道：千川网页登录/);
  const audit=await page.evaluate(()=>({calls:window.calls,db:window.archiveDb}));
  assert.equal(audit.db.A100.rows.filter(r=>r.plan_id).length,50);assert.deepEqual(audit.db.A100.account_ids,['original-A']);
  assert.deepEqual(audit.db['preview-99999999'].account_ids,['B-new']);assert.deepEqual(audit.db.B4.account_ids,['original-B']);
  assert.ok(!audit.calls.some(c=>c.action==='status' && !c.payload.batch_id));
  assert.ok(!audit.calls.some(c=>['publish','resume','publish_remaining','reconcile'].includes(c.action)));
  assert.deepEqual(audit.calls.filter(c=>c.action==='restore').map(c=>c.payload),[{advertiser_id:'88888888',batch_id:'A100'}]);
  await page.getByRole('button',{name:'新建任务'}).click();assert.equal(await page.getByLabel('新任务投放号').inputValue(),'A-third');
  await page.reload();await page.getByLabel('新任务投放号').waitFor();
  assert.equal(await page.getByRole('progressbar').count(),0);
  assert.ok(!await page.evaluate(()=>window.calls.some(c=>c.action==='status')));
});

offline('跨户查看及断开网页登录时不提交，历史执行范围和本次互斥授权彼此独立',async t=>{
  const page=await archivePage(t,{active:false,mode:'dark'});
  await page.evaluate(()=>{
    const b=window.archiveDb.A100;
    b.last_run={run_id:'readable',account_id:b.account_id,scope:'failed',item_ids:b.rows.slice(50,53).map(r=>r.item_id),accept_delivery_conflicts:true,finished_at:1796054520};
    b.rows[50].last_attempt={run_id:'readable'};b.rows[49].status='delivery_conflict';b.rows[49].has_submission_evidence=false;b.rows[49].plan_id='';
    b.submission_evidence_count=49;b.published_count=49;b.conflict_count=1;b.conflict_daily_budget_total='300';b.remaining_with_conflicts_count=51;
  });
  await page.locator('summary').filter({hasText:'投放设置与批次管理'}).click();
  await page.getByRole('button',{name:'刷新本批进度'}).click();
  const journal=page.getByLabel('最近执行记录');await journal.waitFor();
  assert.match(await journal.innerText(),/仅重试失败.*选定 3 条，已实际处理 1 条.*互斥直接发布开启/s);
  assert.match(await journal.innerText(),/另有 1 条投放互斥未纳入这次范围/);
  assert.equal(await page.getByRole('checkbox',{name:'遇到投放互斥时直接发布'}).isChecked(),false);
  await page.getByRole('button',{name:'暂停并存档'}).click();
  await page.getByRole('button',{name:'切换网页登录状态'}).click();
  await page.getByRole('button',{name:'恢复当前任务'}).click();
  const runButton=page.getByRole('button',{name:/开始批量建计划（/});
  await runButton.waitFor();assert.equal(await runButton.isDisabled(),true);
  await page.getByRole('button',{name:'任务存档',exact:true}).click();
  const other=archiveEntry(page,'原有预览 B');await other.waitFor();
  await archiveShot(archiveDialog(page),'archives-dark');
  await other.getByRole('button',{name:'查看'}).click();
  assert.equal(await archiveDialog(page).getByRole('button',{name:'恢复此任务'}).count(),0);
  assert.ok(!await page.evaluate(()=>window.calls.some(c=>c.action==='publish_remaining')));
});

offline('完整工作台从原批返回查漏换号后，新建页不召回旧批；查看原任务不改写本户的新选号',async t=>{
  const page=await archivePage(t,{active:false,fullApp:true});
  await page.getByRole('navigation',{name:'批量建计划步骤'}).getByRole('button',{name:/查漏/}).click();
  await page.locator('.qc-authors label').filter({hasText:'第三个号'}).getByRole('checkbox').check();
  await page.getByRole('button',{name:'任务与存档',exact:true}).click();
  await page.getByRole('region',{name:'本机任务'}).getByText('新任务',{exact:true}).waitFor();
  assert.equal(await page.getByRole('progressbar',{name:'本批已发布进度'}).count(),0);
  await page.getByRole('button',{name:'任务存档',exact:true}).click();
  await archiveEntry(page,'夏季商品 100 条').getByRole('button',{name:'恢复',exact:true}).click();
  await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();
  await page.getByRole('navigation',{name:'批量建计划步骤'}).getByRole('button',{name:/查漏/}).click();
  assert.equal(await page.locator('.qc-authors label').filter({hasText:'第三个号'}).getByRole('checkbox').isChecked(),true);
  const calls=await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_workbench_batch'));
  assert.ok(calls.every(c=>c.action!=='status'|| c.payload.batch_id==='A100'));
  assert.deepEqual(calls.filter(c=>c.action==='restore').map(c=>c.payload.batch_id),['A100']);
  assert.ok(!calls.some(c=>['preview','resume','publish','publish_remaining'].includes(c.action)));
});

function pendingReceiptFixture(){
  const row=(item_id,product_id,status,blocked=false)=>({item_id,product_id,status,plan_name:item_id,account_ids:['a'],
    has_submission_evidence:['submitted','unknown'].includes(status),blocked_by_receipt:blocked});
  const rows=[row('sent-7201','7201','submitted'),row('held-ready','7201','ready',true),
    row('other-ready','1','ready'),row('held-failed','7201','product_failed',true),
    row('held-elsewhere','2','needs_draft',true),row('other-retry','3','needs_draft'),row('other-failed','4','product_failed'),
    row('held-conflict','7201','delivery_conflict',true),row('other-conflict','5','delivery_conflict')];
  return {...fixture(),rows,held_count:4,receipt_pending_count:1,submission_evidence_count:1,can_reconcile:true,
    last_stop_item_id:'sent-7201',publishable_count:2,daily_budget_total:'600',failed_count:2,retry_daily_budget_total:'300',
    conflict_count:2,conflict_daily_budget_total:'300',remaining_count:3,remaining_with_conflicts_count:4};
}
offline('7201 待回执时其他商品可继续，各处理范围的真实按钮只传精确可处理 item',async t=>{
  const samples=[
    {target:'remaining',action:'publish_remaining',ids:['other-ready','other-retry','other-failed']},
    {target:'queue',action:'resume',ids:['other-ready','other-retry']},
    {target:'failed',action:'retry_failed',ids:['other-failed']},
    {target:'conflicts',action:'resolve_conflicts',ids:['other-conflict'],allow:true},
    {target:'remaining',action:'publish_remaining',ids:['other-ready'],limit:1}
  ];
  for(const sample of samples){
    const page=await pageFor(t,pendingReceiptFixture());
    await page.getByRole('button',{name:'核对本批发布回执'}).waitFor();
    const summary=page.getByRole('status').filter({hasText:'1 条待回执'}).first();
    assert.match(await summary.innerText(),/3 条可继续/);
    assert.match(await page.getByRole('list',{name:'批次状态计数'}).innerText(),/待重试\s+1/);
    await page.getByText('调整处理范围',{exact:true}).click();
    await page.getByLabel('处理对象').selectOption(sample.target);
    if(sample.allow)await page.getByRole('checkbox',{name:'遇到投放互斥时直接发布'}).check();
    if(sample.limit){await page.getByRole('combobox',{name:/^本次处理/}).selectOption('custom');await page.getByLabel('处理条数').fill('1');}
    const button=page.getByRole('button',{name:'开始批量建计划（'+sample.ids.length+' 条）',exact:true});
    await page.getByText('本次 '+sample.ids.length+' 条 · 日预算合计 ¥'+(sample.ids.length*300).toLocaleString('zh-CN'),{exact:true}).waitFor();
    assert.deepEqual(await writes(page),[]);
    await button.click();
    const [sent]=await writes(page);
    assert.deepEqual(sent,{action:sample.action,payload:{advertiser_id:owner,batch_id:batchId,expected_item_ids:sample.ids,
      ...(sample.limit?{run_limit:sample.limit}:{}),...(sample.allow?{accept_delivery_conflicts:true}:{})}});
    assert.equal(await page.evaluate(()=>window.fixtureError),undefined);
  }
});
offline('旧状态、活动中队列或损坏的待回执隔离清单都不能绕过发布保护',async t=>{
  for(const state of ['legacy','running','missing-item-id','incorrect-count','unmarked-sibling','missing-flag']){
    const sample=pendingReceiptFixture();
    if(state==='legacy'){
      delete sample.held_count;
      for(const r of sample.rows)delete r.blocked_by_receipt;
      sample.can_resume=sample.can_retry_failed=sample.can_resolve_conflicts=sample.can_publish_remaining=false;
      sample.publishable_count=4;sample.daily_budget_total='1200';
    }else if(state==='running')sample.activity={phase:'checking_receipt',item_id:'sent-7201',position:1,total:9};
    else if(state==='incorrect-count')sample.held_count=0;
    else if(state==='unmarked-sibling'){sample.rows[1].blocked_by_receipt=false;sample.held_count--;}
    else if(state==='missing-flag')delete sample.rows[2].blocked_by_receipt;
    else for(const r of sample.rows){r.product_id=r.item_id;delete r.item_id;}
    const page=await pageFor(t,sample);
    assert.equal(await page.getByRole('button',{name:/^开始批量建计划/}).count(),0);
    assert.deepEqual(await writes(page),[]);
  }
});

offline('同商品在其他批次待回执时，单条互斥入口也只列可处理的计划',async t=>{
  const sample=pendingReceiptFixture();
  sample.rows=sample.rows.filter(r=>r.status!=='submitted');
  sample.receipt_pending_count=0;sample.submission_evidence_count=0;sample.can_reconcile=false;
  const page=await pageFor(t,sample);
  assert.match(await page.getByRole('status').filter({hasText:'暂缓处理'}).innerText(),/4 条.*3 条可继续/);
  await page.getByText('投放互斥，已跳过',{exact:false}).first().click();
  const picker=page.getByLabel('选择要处理的互斥计划');
  assert.deepEqual(await picker.locator('option').evaluateAll(options=>options.map(o=>o.value)),['','other-conflict']);
  await picker.selectOption('other-conflict');
  const one=page.getByRole('button',{name:'仅发布这 1 条',exact:true});
  assert.equal(await one.isDisabled(),true);
  await page.getByRole('checkbox',{name:'直接发布这条互斥计划'}).check();
  await one.click();
  assert.deepEqual(await writes(page),[{action:'resolve_conflicts',payload:{advertiser_id:owner,batch_id:batchId,
    expected_item_ids:['other-conflict'],accept_delivery_conflicts:true}}]);
});

offline('106 款中 7201 待回执时，48 款成功、6 款待重试与 56 款可继续同时可见',async t=>{
  const data=fixture();
  data.rows=data.rows.map((r,i)=>{
    const status=i<48?'published':i<60?'product_failed':i===60?'delivery_conflict':i<67?'needs_draft':i===67?'submitted':'ready';
    return {...r,status,plan_name:i===67?'7201 26.12.01':r.plan_name,plan_id:i<48?'plan-'+i:'',has_submission_evidence:i<48 || i===67,
      message:i===67?'尚未匹配到唯一新计划。':i>=61 && i<67?'抖音号候选分页没有刷新。':'',blocked_by_receipt:false};
  });
  Object.assign(data,{held_count:0,receipt_pending_count:1,submission_evidence_count:49,can_reconcile:true,last_stop_item_id:'item-67',
    publishable_count:44,daily_budget_total:'13200',failed_count:12,retry_daily_budget_total:'3600',
    remaining_count:56,remaining_with_conflicts_count:57});
  for(const mode of ['light','dark']){
    const page=await pageFor(t,data,{mode});
    await page.getByText('已发布 48 / 106 款',{exact:true}).waitFor();
    assert.match(await page.getByRole('status').filter({hasText:'1 款待回执'}).innerText(),/其余 56 款可继续/);
    await page.getByText('本次 56 款 · 日预算合计 ¥16,800',{exact:true}).waitFor();
    if(process.env.QC_BATCH_QA_SCREENSHOTS)
      await page.locator('.qc-batch-service').screenshot({path:path.join(process.env.QC_BATCH_QA_SCREENSHOTS,'receipt-'+mode+'.png')});
    await page.getByText('处理汇总',{exact:false}).first().click();
    await page.getByRole('button',{name:'待重试 6',exact:true}).click();
    assert.equal(await page.getByRole('table').filter({hasText:'抖音号候选分页没有刷新'}).getByRole('row').count(),7);
    assert.deepEqual(await writes(page),[]);
  }
});

offline('106 款批次按官方回执计进度，两种主题保持五层结构和紧凑报错',async t=>{
  for(const mode of ['light','dark']){
    const page=await pageFor(t,fixture(),{mode});
    await page.getByText('已发布 33 / 106 款',{exact:true}).waitFor();
    const bar=page.getByRole('progressbar',{name:'本批已发布进度'});
    assert.deepEqual(await bar.evaluate(p=>[p.value,p.max]),[33,106]);
    await page.getByText('已处理 / 总数',{exact:true}).waitFor();
    await page.getByText('当前商品',{exact:true}).waitFor();
    await page.getByText('当前步骤',{exact:true}).waitFor();
    const counts=page.getByRole('list',{name:'批次状态计数'});
    assert.deepEqual(await counts.getByRole('listitem').allTextContents(),['互斥 1','失败 10','跳过 0','待回执 0','待重试 1']);
    assert.equal(new Set(await counts.getByRole('listitem').evaluateAll(items=>items.map(x=>getComputedStyle(x).color))).size,5);
    const stopped=page.getByRole('complementary',{name:'上次停止原因'});
    assert.match(await stopped.textContent(),/货号 058026.*抖音号候选分页没有刷新/);
    const metrics=await stopped.evaluate(el=>{
      const previous=el.previousElementSibling.getBoundingClientRect(),box=el.getBoundingClientRect(),s=getComputedStyle(el);
      return {space:Math.round(box.top-previous.bottom),radius:s.borderTopLeftRadius,left:s.borderLeftWidth};
    });
    assert.deepEqual(metrics,{space:14,radius:'8px',left:'3px'});
    const start=page.getByRole('button',{name:'开始批量建计划（72 款）',exact:true});
    assert.equal(await start.isEnabled(),true);
    assert.match(await start.getAttribute('aria-describedby'),/-cost$/);
    const budget=page.getByText('本次 72 款 · 日预算合计 ¥21,600',{exact:true});
    const a=await start.boundingBox(),b=await budget.boundingBox();
    assert.ok(b.y>=a.y+a.height && Math.abs(b.x-a.x)<2);
    assert.deepEqual(await writes(page),[]);
  }
});

offline('询问风险与开关分离，键盘和悬停可读；开启后仅本次 73 款进入模拟桥',async t=>{
  const page=await pageFor(t);
  const help=page.getByRole('button',{name:'本次投放互斥风险说明'});
  const toggle=page.getByRole('checkbox',{name:'遇到投放互斥时直接发布'});
  const pop=page.getByRole('tooltip');
  assert.equal(await pop.count(),0);
  await help.hover();
  await pop.waitFor();
  assert.match(await pop.innerText(),/删除.*冲突全域计划.*终止.*小店随心推订单.*不可恢复/);
  await page.mouse.move(0,0);
  await pop.waitFor({state:'hidden'});
  await help.focus();
  await help.press('Enter');
  await pop.waitFor();
  await help.press('Escape');
  await pop.waitFor({state:'hidden'});
  assert.equal(await toggle.isChecked(),false);
  await toggle.focus();await toggle.press('Space');
  await page.getByText('本次 73 款 · 日预算合计 ¥21,900',{exact:true}).waitFor();
  assert.deepEqual(await writes(page),[]);
  await page.getByRole('button',{name:'开始批量建计划（73 款）',exact:true}).click();
  const [sent]=await writes(page);
  assert.equal(sent.action,'publish_remaining');
  assert.equal(sent.payload.accept_delivery_conflicts,true);
  assert.equal(sent.payload.expected_item_ids.length,73);
  assert.ok(!sent.payload.expected_item_ids.includes('item-2') && sent.payload.expected_item_ids.includes('item-33'));
  assert.equal(await page.evaluate(()=>window.fixtureError),undefined);
});

offline('断开千川登录时，重新加入队列仍只移动停止的原 item 到队首',async t=>{
  const page=await pageFor(t,fixture(),{connected:false});
  assert.equal(await page.getByRole('button',{name:'开始批量建计划（72 款）',exact:true}).isDisabled(),true);
  await page.getByRole('button',{name:'重新加入队列',exact:true}).click();
  await page.getByText(/货号 058026 已排到队首/).waitFor();
  assert.deepEqual(await writes(page),[{action:'prioritize',payload:{advertiser_id:owner,batch_id:batchId,item_ids:[stoppedId]}}]);
  assert.equal(await page.getByRole('complementary',{name:'上次停止原因'}).count(),0);
  await page.getByText('处理汇总',{exact:false}).first().click();
  const first=page.getByRole('row').nth(1);
  assert.match(await first.innerText(),/058026/);
  assert.equal(await page.evaluate(()=>window.fixtureError),undefined);
});

offline('发布回执和自动续跑都禁用重排，完成只在全部核实后呈绿色',async t=>{
  const active=fixture();
  active.activity={phase:'retry_wait',retry_round:2,position:0,total:5};
  const waiting=await pageFor(t,active);
  await waiting.getByText('正在等待第 2 轮自动重试',{exact:true}).waitFor();
  assert.equal(await waiting.getByRole('button',{name:'重新加入队列'}).count(),0);
  const evidence=fixture();
  evidence.rows[62]={...evidence.rows[62],status:'submitted',has_submission_evidence:true};
  evidence.can_reconcile=true;evidence.publishable_count--;evidence.submission_evidence_count++;evidence.receipt_pending_count++;
  const review=await pageFor(t,evidence);
  await review.getByRole('button',{name:'核对本批发布回执'}).waitFor();
  assert.equal(await review.getByRole('button',{name:'重新加入队列'}).count(),0);
  const finished={...fixture(),rows:[fixture().rows[1]],last_stop_item_id:'',publishable_count:0,conflict_count:0,
    failed_count:0,submission_evidence_count:1,remaining_count:0,remaining_with_conflicts_count:0,
    can_retry_failed:false,can_publish_remaining:false,can_resolve_conflicts:false,can_resume:false};
  const done=await pageFor(t,finished);
  await done.getByText('全部完成',{exact:true}).waitFor();
  finished.rows[0]={...finished.rows[0],status:'published_pause_pending'};
  finished.receipt_pending_count=1;finished.can_reconcile=true;
  const pending=await pageFor(t,finished);
  await pending.getByText('待回执 1',{exact:true}).first().waitFor();
  assert.equal(await pending.getByText('全部完成',{exact:true}).count(),0);
});

offline('新批次一次点击生成范围并启动，预览不一致时不调用发布',async t=>{
  for(const mismatch of [false,true]){
    const context=await browser.newContext({serviceWorkers:'block'});
    t.after(()=>context.close());
    await context.route('**/*',route=>route.request().url().startsWith(baseUrl+'/')?route.continue():route.abort());
    const row={...fixture().rows[45],status:'ready'};
    const targets=[{product_id:row.product_id,account_ids:row.account_ids,plan_name:row.plan_name}];
    const prepared={...fixture(),batch_id:'new',rows:[mismatch?{...row,account_ids:['unexpected']}:row],started:false,
      publishable_count:1,failed_count:0,conflict_count:0,receipt_pending_count:0,submission_evidence_count:0,
      remaining_count:1,remaining_with_conflicts_count:1,daily_budget_total:'300',can_publish:true};
    await context.addInitScript(values=>Object.assign(window,values),{sample:{batch_id:'',rows:[],account_id:owner},
      mode:'light',connected:true,settings:{budget:300,roi:7.99},targets,prepared});
    const page=await context.newPage();
    await page.goto(baseUrl+'/fixture');
    await page.getByRole('checkbox',{name:'遇到投放互斥时直接发布'}).check();
    await page.getByRole('button',{name:'开始批量建计划',exact:true}).click();
    if(mismatch){
      await page.getByRole('complementary',{name:'最新错误'}).waitFor();
      assert.deepEqual((await writes(page)).map(c=>c.action),['preview']);
    }else{
      await page.waitForFunction(()=>window.calls.some(c=>c.action==='publish_remaining'));
      const [preview,publish]=await writes(page);
      assert.equal(preview.action,'preview');
      assert.deepEqual(publish.payload,{advertiser_id:owner,batch_id:'new',expected_item_ids:[row.item_id],accept_delivery_conflicts:true});
    }
  }
});
