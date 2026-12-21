import assert from 'node:assert/strict';
import {before,after,test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdir,mkdtemp,rm} from 'node:fs/promises';
import {homedir,tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';

const ui=fileURLToPath(new URL('../',import.meta.url)),require=createRequire(import.meta.url);
const bundled=path.join(homedir(),'.cache','codex-runtimes','codex-primary-runtime','dependencies','node','node_modules','playwright-core');
const playwright=[process.env.PLAYWRIGHT_MODULE,'playwright','playwright-core',bundled].filter(Boolean).find(id=>{
  try{return !!require.resolve(id);}catch{return false;}
});
const entryUrl='/src/__isolated_prepare_wizard.jsx',entryPath=path.join(ui,entryUrl.slice(1)).replaceAll('\\','/');
const entry=`
import React from 'react';
import {createRoot} from 'react-dom/client';
import QianchuanPrepare from './QianchuanPrepare';
import './style.css';
import './qianchuan.css';
const owner='88888888',people=[{id:'first',name:'样例'},{id:'second',name:'男装号'}];
const products=[{id:'3911111111111111111',name:'休闲长裤',product_code:'86013'},{id:'3911111111111111112',name:'羊毛外套',product_code:'86014'}];
const ok=data=>({ok:true,data:structuredClone(data)});
window.calls=[];window.transitions=[];
let current=window.sample || {rows:[]};
function roster(p){return {product_id:p.id,account_id:owner,status:'complete',source:'web',cache_source:'local',roster_complete:true,
  accounts_complete:true,accounts:people.map(a=>({...a,eligible:true,mall:true,selected:false})),evidence_at:Date.now()/1000,expires_at:Date.now()/1000+86400};}
async function call(service,action,payload){
  window.calls.push({service,action,payload});
  if(service==='qianchuan_batch_accounts' && action==='cached')return ok({state:'cached',advertiser_id:owner,account_ids:payload.account_ids,
    rows:payload.products.map(p=>window.noCache?{product_id:p.id,status:'pending'}:roster(p))});
  if(service==='qianchuan_lookup_settings' && action==='codes')return ok({styles:Object.fromEntries(products.map(p=>[p.id,{code:p.product_code,checked_at:Date.now()/1000}]))});
  if(service==='qianchuan_workbench_batch'){
    if(action==='restore_draft')return window.draftFailure?{ok:false,error:'原批次商品已变更'}:
      ok({form:{product_ids:[products[1].id],budget:'260',roi:'4',include_videos:false,pause_when_empty:true}});
    if(action==='save_draft')return ok({saved:true});
    if(action==='names')return ok({naming_date:'2026-12-02',rows:payload.products.map(p=>({product_id:p.id,status:'ready',plan_name:p.product_code+' 26.12.02'}))});
    if(action==='status')return ok(current);
    if(action==='archives')return ok({archives:window.sample?[{...window.sample,total:window.sample.rows.length}]:[]});
    if(action==='preview'){
      const rows=payload.product_ids.map((id,i)=>({item_id:'prepared-'+i,product_id:id,status:'ready',account_ids:payload.account_ids,
        plan_name:products.find(p=>p.id===id).product_code+' 26.12.02',has_submission_evidence:false,blocked_by_receipt:false}));
      current={batch_id:'local-preview',account_id:owner,started:false,rows,account_ids:payload.account_ids,budget:String(payload.budget),roi:String(payload.roi),
        publishable_count:rows.length,daily_budget_total:String(rows.length*payload.budget),can_publish:true,can_publish_remaining:true,
        remaining_count:rows.length,remaining_with_conflicts_count:rows.length,receipt_pending_count:0,submission_evidence_count:0,
        failed_count:0,conflict_count:0,held_count:0,independent_account_ids:[]};
      return ok(current);
    }
    throw Error('Unexpected publication action '+action);
  }
  throw Error('Unexpected service '+service+'/'+action);
}
function Harness(){
  const [step,setStep]=React.useState(window.step || 'settings'),[independent,setIndependent]=React.useState([]);
  const [job,setJob]=React.useState({state:'idle',rows:[],total:0,processed:0});
  const [selection,setSelection]=React.useState(products.map(p=>p.id));
  const [prefs,setPrefs]=React.useState({smart_coupon:'off',aigc_creative:'on',commission:'on'});
  const jobState={job,loaded:true,working:false,act:async(action,payload)=>{
    window.calls.push({service:'qianchuan_batch_accounts',action,payload});
    const result={job_id:'roster-job',advertiser_id:owner,account_ids:payload.account_ids,state:'complete',read_mode:payload.read_mode,
      rows:payload.products.map(roster),total:payload.products.length,processed:payload.products.length};
    setJob(result);return result;
  }};
  const focus=window.saved?{mode:'saved',id:window.sample.batch_id,revision:0}:undefined;
  return <div className={'app '+(window.mode || 'light')} style={{minWidth:0}}><main className="qc-page"><div className="qc-body">
    <QianchuanPrepare active localReady ready={window.connected!==false} sessionOwner={window.connected===false?'':owner} requiredOwner={owner}
      jobState={jobState} products={products} catalogProducts={products} selected={selection} onRestoreProducts={setSelection} lookupAuthors={people}
      busy={false} reading={false} call={call} run={(_label,fn)=>fn().catch(e=>{window.fixtureError=String(e);})}
      goScan={()=>window.transitions.push('scan')} onDraft={()=>window.transitions.push('draft')} apiRosterOwner={owner}
      preparationStep={step} onPreparationStep={next=>{window.transitions.push(next);setStep(next);}}
      {...(window.explicitChannel===false?{}:{channel:window.channel || 'web'})}
      campaignPreferences={{owner,loaded:true,values:prefs,change:(key,value)=>setPrefs(p=>({...p,[key]:value}))}}
      independentIds={independent} onIndependent={setIndependent} taskFocus={focus} viewingSavedBatch={!!window.saved}
      login={<span>登录状态入口</span>}/>
  </div></main></div>;
}
createRoot(document.querySelector('#root')).render(<Harness/>);
`;
let server,browser,cache,baseUrl;
before(async()=>{
  if(!playwright)return;
  cache=await mkdtemp(path.join(tmpdir(),'qc-prepare-view-'));
  server=await createServer({root:ui,configFile:false,cacheDir:cache,logLevel:'error',optimizeDeps:{entries:[]},server:{host:'127.0.0.1',port:0},plugins:[{
    name:'isolated-prepare-wizard',enforce:'pre',
    resolveId(id){if(id===entryUrl || id===entryPath)return entryPath;},load(id){if(id===entryPath)return entry;},
    configureServer(vite){vite.middlewares.use('/fixture',(_,res)=>{
      res.setHeader('content-type','text/html; charset=utf-8');
      res.end('<!doctype html><html lang="zh-CN"><meta charset="utf-8"><div id="root"></div><script type="module" src="'+entryUrl+'"></script></html>');
    });}
  }]});
  await server.listen();baseUrl='http://127.0.0.1:'+server.httpServer.address().port;
  const chrome=path.join(process.env.ProgramFiles || '', 'Google','Chrome','Application','chrome.exe');
  browser=await require(playwright).chromium.launch({headless:true,executablePath:process.env.CHROMIUM_EXECUTABLE || (existsSync(chrome)?chrome:undefined)});
});
after(async()=>{await browser?.close();await server?.close();if(cache)await rm(cache,{recursive:true,force:true,maxRetries:2});});
const offline=(title,fn)=>test(title,{skip:playwright?false:'Requires local Playwright and Chromium'},fn);
async function pageFor(t,settings={}){
  const context=await browser.newContext({serviceWorkers:'block',viewport:{width:1100,height:1000}});t.after(()=>context.close());
  await context.route('**/*',route=>route.request().url().startsWith(baseUrl+'/')?route.continue():route.abort());
  await context.addInitScript(values=>{Object.assign(window,values);window.localStorage.setItem('qc-roster-channel:88888888','api');},settings);
  const page=await context.newPage(),errors=[];page.on('pageerror',e=>errors.push(e.message));page.setDefaultTimeout(6000);
  await page.goto(baseUrl+'/fixture');await page.getByRole('region',{name:'建计划准备'}).waitFor();
  t.after(()=>assert.deepEqual(errors,[]));return page;
}
async function configure(page){
  await page.getByLabel('共用日预算（元）').fill('300');await page.getByLabel('共用综合营销 ROI').fill('7.99');
  await page.waitForFunction(()=>[...document.querySelectorAll('button')].some(b=>b.textContent==='下一步：核对并发布' && !b.disabled));
}
const publicationCalls=page=>page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_workbench_batch' && ['preview','start','publish','publish_remaining','resume'].includes(c.action)));

offline('设置和核对分步显示，下一步不建预览或发布，返回保留设置且不重读选号',async t=>{
  const page=await pageFor(t);
  assert.equal(await page.getByRole('heading',{name:'核对并发布',exact:true}).count(),0);
  assert.equal(await page.getByRole('button',{name:'开始批量建计划',exact:true}).count(),0);
  assert.equal(await page.getByRole('button',{name:'下一步：核对并发布'}).isDisabled(),true);
  await configure(page);
  const cacheReads=await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_batch_accounts').length);
  await page.getByRole('button',{name:'下一步：核对并发布'}).click();
  const summary=page.getByRole('definition').filter({hasText:'千川网页登录'});
  assert.equal(await summary.count(),1);
  assert.equal(await page.getByLabel('共用日预算（元）').count(),0);
  assert.match(await page.locator('[aria-label="本次创建摘要"]').innerText(),/2 款商品 · 可准备 2 条计划/);
  assert.match(await page.locator('[aria-label="本次创建摘要"]').innerText(),/样例、男装号/);
  assert.match(await page.locator('[aria-label="本次创建摘要"]').innerText(),/¥600/);
  assert.deepEqual(await publicationCalls(page),[]);
  await page.getByRole('button',{name:'上一步：修改设置'}).click();
  assert.equal(await page.getByLabel('共用日预算（元）').inputValue(),'300');
  assert.equal(await page.getByLabel('共用综合营销 ROI').inputValue(),'7.99');
  assert.equal(await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_batch_accounts').length),cacheReads);
  assert.equal(await page.getByRole('button',{name:'开始批量建计划',exact:true}).count(),0);
});

offline('指定网页登录通道时忽略旧API偏好，自动与手动核实均只发网页读取',async t=>{
  const page=await pageFor(t,{noCache:true});
  await page.waitForFunction(()=>window.calls.some(c=>c.service==='qianchuan_batch_accounts' && c.action==='start'));
  await page.locator('summary').filter({hasText:'重新核实本批选号'}).click();
  assert.equal(await page.getByRole('button',{name:'改用授权 API'}).count(),0);
  await page.getByRole('button',{name:'重新核实全部 2 款'}).click();
  const requests=await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_batch_accounts' && c.action==='start'));
  assert.equal(requests.length,2);assert.deepEqual(requests.map(r=>r.payload.read_mode),['web','web']);
  assert.deepEqual(await publicationCalls(page),[]);
});

offline('未指定通道的旧调用保留原读取选择兼容',async t=>{
  const page=await pageFor(t,{explicitChannel:false});
  await page.locator('summary').filter({hasText:'读取方式与重新核实'}).click();
  assert.equal(await page.getByRole('button',{name:'改用千川网页'}).isVisible(),true);
  assert.equal(await page.getByText('打开此页只读取本机记录。点击补查、重试或重新核实后才会使用千川 API 额度。').isVisible(),true);
  assert.deepEqual(await publicationCalls(page),[]);
});

offline('网页登录未连接时不会因API可用而悄悄切换读取',async t=>{
  const page=await pageFor(t,{noCache:true,connected:false});
  await page.waitForFunction(()=>window.calls.some(c=>c.service==='qianchuan_batch_accounts' && c.action==='cached'));
  assert.equal(await page.getByRole('button',{name:'一键读取整批可选抖音号'}).isDisabled(),true);
  assert.equal(await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_batch_accounts' && c.action==='start').length),0);
  assert.equal(await page.getByRole('button',{name:'改用授权 API'}).count(),0);
  assert.deepEqual(await publicationCalls(page),[]);
});

offline('显式预览后返回设置会隐藏未提交确认，再到核对页沿用预览并保留原互斥同意逻辑',async t=>{
  const page=await pageFor(t);await configure(page);await page.getByRole('button',{name:'下一步：核对并发布'}).click();
  await page.getByRole('button',{name:'预览整批发布',exact:true}).click();
  await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();
  assert.deepEqual((await publicationCalls(page)).map(c=>c.action),['preview']);
  await page.getByRole('button',{name:'上一步：修改设置'}).click();
  assert.equal(await page.getByRole('progressbar',{name:'本批已发布进度'}).count(),0);
  assert.equal(await page.locator('.qc-publish-preview').count(),0);
  await page.getByRole('button',{name:'下一步：核对并发布'}).click();
  await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();
  assert.deepEqual((await publicationCalls(page)).map(c=>c.action),['preview']);
});

function saved({running=false,receipt=false}={}){
  const rows=[{item_id:'saved-item',product_id:'3911111111111111111',plan_name:'86013 26.12.02',account_ids:['first','second'],
    status:receipt?'submitted':running?'ready':'published',has_submission_evidence:receipt || !running,plan_id:!receipt && !running?'88000088':''}];
  return {batch_id:'saved-batch',account_id:'88888888',title:'保留的任务',started:!running,rows,account_ids:['first','second'],budget:'300',roi:'7.99',
    daily_budget_total:running?'300':'0',publishable_count:running?1:0,remaining_count:running?1:0,receipt_pending_count:receipt?1:0,
    submission_evidence_count:receipt || !running?1:0,failed_count:0,conflict_count:0,held_count:0,
    activity:running?{phase:'filling_field',item_id:'saved-item',product_id:rows[0].product_id,position:1,total:1,detail:{label:'日预算',value:'300'}}:null};
}
offline('API通道不会出现网页配置或读取，但已存任务、运行中和待回执进度始终可见',async t=>{
  for(const options of [{saved:true,sample:saved()},{sample:saved({running:true})},{sample:saved({receipt:true})}]){
    const page=await pageFor(t,{channel:'api',...options});
    await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();
    assert.equal(await page.getByLabel('共用日预算（元）').count(),0);
    assert.equal(await page.getByRole('button',{name:'下一步：核对并发布'}).count(),0);
    assert.equal(await page.evaluate(()=>window.calls.filter(c=>c.service==='qianchuan_batch_accounts').length),0);
    assert.deepEqual(await publicationCalls(page),[]);
  }
});

offline('核对摘要适配明暗主题及窄窗口，只有一个当前步骤',async t=>{
  for(const mode of ['light','dark']){
    const page=await pageFor(t,{mode});await configure(page);await page.getByRole('button',{name:'下一步：核对并发布'}).click();
    assert.equal(await page.getByRole('heading',{name:'核对并发布',exact:true}).count(),1);
    if(process.env.QC_PREPARE_QA_SHOTS){await mkdir(process.env.QC_PREPARE_QA_SHOTS,{recursive:true});
      await page.locator('.qc-prepare').screenshot({path:path.join(process.env.QC_PREPARE_QA_SHOTS,'prepare-review-'+mode+'.png'),animations:'disabled'});}
    await page.setViewportSize({width:420,height:900});
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=document.documentElement.clientWidth+1),true);
  }
});

offline('恢复草稿回填五项设置且不创建预览或发布',async t=>{
  const page=await pageFor(t);
  await page.getByRole('button',{name:'恢复草稿'}).click();
  await page.getByText('已恢复草稿，请核对表单。').waitFor();
  await page.getByRole('button',{name:'保存草稿'}).click();
  const payload=await page.evaluate(()=>window.calls.find(c=>c.action==='save_draft').payload);
  assert.deepEqual(payload,{advertiser_id:'88888888',purpose:'batch_create',form:{product_ids:['3911111111111111112'],
    budget:'260',roi:'4',include_videos:false,pause_when_empty:true}});
  assert.deepEqual(await publicationCalls(page),[]);
});

offline('草稿来源核验失败显示原文且保留当前表单',async t=>{
  const page=await pageFor(t,{draftFailure:true});
  await configure(page);
  await page.getByRole('button',{name:'恢复草稿'}).click();
  await page.getByRole('alert').filter({hasText:'原批次商品已变更'}).waitFor();
  await page.getByRole('button',{name:'保存草稿'}).click();
  const form=await page.evaluate(()=>window.calls.find(c=>c.action==='save_draft').payload.form);
  assert.deepEqual(form,{product_ids:['3911111111111111111','3911111111111111112'],budget:'300',roi:'7.99',include_videos:true,pause_when_empty:false});
  assert.deepEqual(await publicationCalls(page),[]);
});
