import assert from 'node:assert/strict';
import {after,before,test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdir,mkdtemp,rm,writeFile} from 'node:fs/promises';
import {homedir,tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';

// This fixture imports the actual page and hooks. Only the desktop bridge is replaced.
// All requests outside this one local Vite server are denied, including service workers.
const ui=fileURLToPath(new URL('../',import.meta.url)),require=createRequire(import.meta.url);
const bundled=path.join(homedir(),'.cache','codex-runtimes','codex-primary-runtime','dependencies','node','node_modules','playwright-core');
const playwright=[process.env.PLAYWRIGHT_MODULE,'playwright','playwright-core',bundled].filter(Boolean).find(id=>{
  try{return !!require.resolve(id);}catch{return false;}
});
const ownerA='88888888',ownerB='99999999';
const productA='3911111111111111111',productA2='3911111111111111112',productB='3922222222222222221';
const channels={web:'千川网页登录',api:'开放平台 API',hybrid:'混合模式'};
const entryUrl='/src/__isolated_full_workflow.jsx',entryPath=path.join(ui,entryUrl.slice(1)).replaceAll('\\','/');
const entry=`
import React from 'react';
import {createRoot} from 'react-dom/client';
import Qianchuan from './Qianchuan';
import './style.css';
import './qianchuan.css';
const fixture=window.fixture,now=Math.floor(Date.now()/1000);
window.calls=[];window.unexpectedCalls=[];
const products={
  '88888888':[{id:'3911111111111111111',name:'A 户休闲长裤',product_code:'86013'},{id:'3911111111111111112',name:'A 户羊毛外套',product_code:'86014'}],
  '99999999':[{id:'3922222222222222221',name:'B 户商务衬衫',product_code:'97001'}]
};
const people={
  '88888888':[{id:'first',name:'样例'},{id:'second',name:'男装号'}],
  '99999999':[{id:'other',name:'另一店抖音号'}]
};
const settings=Object.fromEntries(Object.keys(products).map(owner=>[owner,{
  catalog:{items:products[owner],label:owner==='88888888'?'A 户商品清单':'B 户商品清单',updated_at:now},
  authors:people[owner].map(a=>a.id),product_ids:[],excluded_products:[],other_lists:[],
  campaign_switches:{smart_coupon:'off',aigc_creative:'on',commission:'on'},campaign_revision:1
}]));
const batches={};
const ok=data=>({ok:true,data:structuredClone(data)});
const ownerOf=p=>p?.owner || p?.advertiser_id || p?.expected_advertiser_id || p?.expected_account_id || fixture.webOwner;
function roster(owner,p){return {product_id:p.id,account_id:owner,status:'complete',source:'web',cache_source:'local',
  roster_complete:true,accounts_complete:true,accounts:people[owner].map(a=>({...a,eligible:true,mall:true,selected:false})),
  evidence_at:now,expires_at:now+86400};}
function lookup(owner,payload,source){return {advertiser_id:owner,complete:true,source,scope:'离线完整计划范围',
  ...(source==='dual'?{source_scopes:{API:'离线 API 范围','千川后台':'离线网页范围'}}:{}),
  items:payload.shop_products.map(p=>({...p,product_plans:{status:'none',plan_ids:[],conflict:false},
    coverage_account_ids:people[owner].map(a=>a.id),
    accounts:people[owner].map(a=>({...a,status:'missing',plan_ids:[]}))}))};}
function status(){return {connected:fixture.apiConnected,advertiser_id:fixture.apiConnected?fixture.apiOwner:'',
  template:{budget:300,roi:7.99,include_videos:true,pause_when_empty:false,aigc:true,commission:true}};}
async function call(service,action,payload={}){
  window.calls.push({service,action,payload:structuredClone(payload)});
  const owner=ownerOf(payload);
  if(service==='qianchuan_background_session' && ['status','resume'].includes(action))return ok({kind:'dedicated',account_id:fixture.webOwner,
    ready:{qianchuan:fixture.webConnected,catalog:true},configured:{qianchuan:true,catalog:true}});
  if(service==='qianchuan_local_oauth' && action==='status')return ok({phase:fixture.apiConnected?'connected':'idle',
    advertiser_id:fixture.apiConnected?fixture.apiOwner:'',advertisers:fixture.apiConnected?[{id:fixture.apiOwner,name:'离线授权投放户'}]:[],
    accounts_complete:true});
  if(service==='qianchuan_lookup_settings'){
    const stored=settings[owner] || {authors:[],product_ids:[],excluded_products:[],other_lists:[]};
    if(action==='codes')return ok({styles:Object.fromEntries((products[owner] || []).map(p=>[p.id,{code:p.product_code,checked_at:now}]))});
    if(['authors','product_ids'].includes(action))stored[action]=payload[action];
    if(action==='campaign_switches'){stored.campaign_switches={...stored.campaign_switches,...payload.changes};stored.campaign_revision=payload.selected_at;}
    if(action==='exclude')stored.excluded_products=[...stored.excluded_products,...payload.product_ids.map(id=>({id}))];
    if(['load','authors','product_ids','campaign_switches','exclude'].includes(action))return ok({...stored,...(action==='exclude'?{changed:payload.product_ids.length}:{})});
  }
  if(service==='qianchuan_workbench_lookup'){
    if(action==='accounts')return ok({accounts:people[owner] || []});
    if(['scan','dual'].includes(action))return ok(lookup(owner,payload,action==='dual'?'dual':'web'));
  }
  if(service==='qianchuan'){
    if(action==='status')return ok(status());
    if(action==='lookup_plans')return ok(lookup(owner,payload,'api'));
    if(action==='accounts')return ok({items:people[owner].map((a,i)=>({id:String(55000000+i),show_id:a.id,name:a.name,mall:true,eligible:payload.product_ids}))});
    if(action==='preview')return ok({preview_id:'api-offline-preview-'+owner,daily_total:payload.budget*payload.product_ids.length,
      created_daily_total:payload.budget*payload.product_ids.length,rows:payload.product_ids.map(id=>({id,name:products[owner].find(p=>p.id===id).name,
        plan_name:'OFFLINE API '+id,accounts:payload.account_ids,videos:1,action:'active',reason:''}))});
  }
  if(service==='qianchuan_batch_accounts'){
    if(action==='status')return ok({state:'idle'});
    if(action==='cached')return ok({state:'cached',advertiser_id:owner,account_ids:payload.account_ids,rows:payload.products.map(p=>roster(owner,p))});
  }
  if(service==='qianchuan_workbench_batch'){
    if(action==='archives')return ok({archives:[]});
    if(action==='status')return ok(batches[owner] || {rows:[]});
    if(action==='names')return ok({naming_date:'2026-12-02',rows:payload.products.map(p=>({product_id:p.id,status:'ready',
      plan_name:(p.product_code || products[owner]?.find(row=>row.id===p.id)?.product_code || 'ITEM')+' 26.12.02'}))});
    if(action==='preview'){
      const rows=payload.product_ids.map((id,i)=>({item_id:'preview-'+i,product_id:id,status:'ready',account_ids:payload.account_ids,
        plan_name:'OFFLINE WEB '+id,has_submission_evidence:false,blocked_by_receipt:false}));
      batches[owner]={batch_id:'web-offline-preview-'+owner,account_id:owner,started:false,rows,account_ids:payload.account_ids,
        budget:String(payload.budget),roi:String(payload.roi),independent_account_ids:[],publishable_count:rows.length,
        daily_budget_total:String(payload.budget*rows.length),remaining_count:rows.length,remaining_with_conflicts_count:rows.length,
        receipt_pending_count:0,submission_evidence_count:0,failed_count:0,conflict_count:0,held_count:0,
        can_publish:true,can_publish_remaining:true};
      return ok(batches[owner]);
    }
  }
  if(service==='qianchuan_workbench_receipt' && action==='status')return ok({rows:[]});
  if(service==='qianchuan_existing_plan' && action==='status')return ok(null);
  window.unexpectedCalls.push({service,action});
  throw Error('Offline fixture rejects '+service+'/'+action);
}
createRoot(document.querySelector('#root')).render(<div className={'app '+(fixture.theme || 'light')}><Qianchuan active ready call={call}/></div>);
`;
let server,browser,cache,baseUrl;
before(async()=>{
  if(!playwright)return;
  cache=await mkdtemp(path.join(tmpdir(),'qc-full-workflow-'));
  server=await createServer({root:ui,configFile:false,cacheDir:cache,logLevel:'error',optimizeDeps:{entries:[]},
    server:{host:'127.0.0.1',port:0},plugins:[{name:'isolated-full-workflow',enforce:'pre',
      resolveId(id){if(id===entryUrl || id===entryPath)return entryPath;},load(id){if(id===entryPath)return entry;},
      configureServer(vite){vite.middlewares.use('/fixture',(_,res)=>{res.setHeader('content-type','text/html; charset=utf-8');
        res.end('<!doctype html><html lang="zh-CN"><meta charset="utf-8"><div id="root"></div><script type="module" src="'+entryUrl+'"></script></html>');});}
    }]});
  await server.listen();baseUrl='http://127.0.0.1:'+server.httpServer.address().port;
  const chrome=path.join(process.env.ProgramFiles || '', 'Google','Chrome','Application','chrome.exe');
  browser=await require(playwright).chromium.launch({headless:true,executablePath:process.env.CHROMIUM_EXECUTABLE || (existsSync(chrome)?chrome:undefined)});
});
after(async()=>{await browser?.close();await server?.close();if(cache)await rm(cache,{recursive:true,force:true,maxRetries:2});});
const offline=(title,fn)=>test(title,{skip:playwright?false:'Requires local Playwright and Chromium'},fn);
async function pageFor(t,options={}){
  const context=await browser.newContext({serviceWorkers:'block',viewport:{width:1440,height:1100}});
  const external=[];await context.route('**/*',route=>{
    if(route.request().url().startsWith(baseUrl+'/'))return route.continue();
    external.push(route.request().url());return route.abort();
  });
  await context.addInitScript(fixture=>{
    window.fixture=fixture;localStorage.clear();localStorage.setItem('qc-workflow-channel',fixture.mode);
    // A stale API preference must never override the selected web execution channel.
    localStorage.setItem('qc-roster-channel:88888888','api');
  },{mode:'web',webOwner:ownerA,apiOwner:ownerA,webConnected:true,apiConnected:true,...options});
  const page=await context.newPage(),errors=[];page.on('pageerror',error=>errors.push(error.message));page.setDefaultTimeout(7000);
  t.after(async()=>{
    try{assert.deepEqual(errors,[]);assert.deepEqual(external,[]);assert.deepEqual(await page.evaluate(()=>window.unexpectedCalls),[]);}
    finally{await context.close();}
  });
  await page.goto(baseUrl+'/fixture');await page.getByRole('region',{name:'选择接入方式',exact:true}).waitFor();
  await page.waitForFunction(()=>window.calls.some(c=>c.service==='qianchuan_lookup_settings' && c.action==='load'));
  return page;
}
const nav=page=>page.getByRole('navigation',{name:'批量建计划步骤'});
const step=async page=>(await nav(page).locator('[aria-current="step"]').innerText()).replace(/\s+/g,' ');
const calls=page=>page.evaluate(()=>window.calls);
const lookupCalls=async page=>(await calls(page)).filter(c=>c.service==='qianchuan_workbench_lookup' && ['scan','dual'].includes(c.action) || c.service==='qianchuan' && c.action==='lookup_plans');
const publishCalls=async page=>(await calls(page)).filter(c=>
  c.service==='qianchuan_workbench_batch' && ['start','publish','publish_remaining','resume','retry_failed','resolve_conflicts'].includes(c.action) ||
  c.service==='qianchuan' && ['publish','roi_apply','pause_retry'].includes(c.action) ||
  c.service==='qianchuan_existing_plan' && c.action==='confirm');
async function capture(page,name){
  const directory=process.env.QC_WORKFLOW_QA_SHOTS;
  if(!directory)return;
  if(name==='04-settings')await page.waitForFunction(()=>[...document.querySelectorAll('button')]
    .some(button=>button.textContent==='下一步：核对并发布' && !button.disabled));
  await mkdir(directory,{recursive:true});
  const viewport=page.viewportSize(),originalClass=await page.locator('.app').getAttribute('class');
  const check=await page.evaluate(()=>{
    const visible=el=>el.getClientRects().length>0 && getComputedStyle(el).visibility!=='hidden';
    const main=document.querySelector('.qc-page');
    return {viewport:innerWidth,scrollWidth:document.documentElement.scrollWidth,
      pageWidth:main.clientWidth,pageScrollWidth:main.scrollWidth,
      visiblePreparationPanels:[...document.querySelectorAll('[aria-label="建计划准备"]')].filter(visible).length,
      currentSteps:[...document.querySelectorAll('[aria-label="批量建计划步骤"] [aria-current="step"]')].filter(visible).map(el=>el.textContent),
      visibleBudgetFields:[...document.querySelectorAll('label')].filter(el=>visible(el) && el.textContent==='共用日预算（元）').length};
  });
  try{
    const contentHeight=await page.locator('.qc-body').evaluate(el=>Math.ceil(el.scrollHeight));
    await page.setViewportSize({width:viewport.width,height:Math.max(viewport.height,contentHeight+16)});
    await page.locator('.qc-page').evaluate(el=>el.scrollTo(0,0));
    for(const theme of ['light','dark']){
      await page.locator('.app').evaluate((el,mode)=>{el.classList.remove('light','dark');el.classList.add(mode);},theme);
      await page.screenshot({path:path.join(directory,name+'-'+theme+'.png'),fullPage:true,animations:'disabled'});
    }
    await writeFile(path.join(directory,name+'-layout.json'),JSON.stringify(check,null,2));
  }finally{
    await page.locator('.app').evaluate((el,value)=>el.setAttribute('class',value),originalClass);
    await page.setViewportSize(viewport);
  }
}
async function enterLookup(page){
  await page.getByRole('button',{name:'下一步：查漏',exact:true}).click();
  await page.getByRole('button',{name:'一键查漏',exact:true}).waitFor();
  assert.match(await step(page),/2.*查漏/);
}
async function lookup(page){
  await enterLookup(page);await page.getByRole('button',{name:'一键查漏',exact:true}).click();
  await page.getByRole('region',{name:'选择处理商品',exact:true}).waitFor();
  assert.match(await step(page),/3.*筛选/);
}
async function settings(page){
  await page.getByRole('button',{name:/下一步：设置计划/}).click();
  await page.waitForFunction(()=>document.querySelector('[aria-label="批量建计划步骤"] [aria-current="step"]')?.textContent.includes('计划设置'));
  assert.match(await step(page),/4.*计划设置/);
}
async function webReview(page){
  await page.getByLabel('共用日预算（元）').fill('300');await page.getByLabel('共用综合营销 ROI').fill('7.99');
  await capture(page,'04-settings');
  await page.getByRole('button',{name:'下一步：核对并发布',exact:true}).click();
  await page.locator('[aria-label="本次创建摘要"]').waitFor();
  assert.match(await step(page),/5.*批量建计划/);
}

offline('整页默认从登录与接入开始，五步清楚，下一步只进入查漏',async t=>{
  const page=await pageFor(t);
  assert.equal(await nav(page).getByRole('button').count(),5);assert.match(await step(page),/1.*登录与接入/);
  assert.equal(await page.getByRole('radio',{name:'千川网页登录',exact:true}).getAttribute('aria-checked'),'true');
  assert.equal(await page.getByLabel('共用日预算（元）').isVisible().catch(()=>false),false);
  assert.deepEqual(await lookupCalls(page),[]);assert.deepEqual(await publishCalls(page),[]);
  await capture(page,'01-connect');
  await enterLookup(page);assert.equal(await page.getByRole('combobox',{name:'切换接入方式'}).inputValue(),'web');
  assert.deepEqual(await lookupCalls(page),[]);assert.deepEqual(await publishCalls(page),[]);
});

for(const [mode,action,service] of [['web','scan','qianchuan_workbench_lookup'],['api','lookup_plans','qianchuan'],['hybrid','dual','qianchuan_workbench_lookup']]){
  offline('选择'+channels[mode]+'时，一键查漏只调用 '+service+'/'+action,async t=>{
    const page=await pageFor(t,{mode});await lookup(page);
    const reads=await lookupCalls(page);assert.equal(reads.length,1);assert.equal(reads[0].service,service);assert.equal(reads[0].action,action);
    assert.deepEqual(reads[0].payload.shop_products.map(p=>p.id),[productA,productA2]);
    assert.deepEqual(reads[0].payload.account_ids,['first','second']);
    assert.equal(reads[0].payload.expected_advertiser_id || reads[0].payload.expected_account_id,ownerA);
    assert.match(await page.locator('.qc-finding-source').innerText(),mode==='hybrid'?/API 与网页登录联合核对/:mode==='api'?/千川 API/:/千川网页登录/);
    if(mode==='web')await capture(page,'03-products');
    assert.deepEqual(await publishCalls(page),[]);
  });
}

offline('所选通道未连接或混合模式跨户时不使用另一个已连接通道代跑',async t=>{
  for(const configuration of [{mode:'web',webConnected:false},{mode:'api',apiConnected:false},{mode:'hybrid',apiOwner:ownerB}]){
    const page=await pageFor(t,configuration);
    const selected=page.getByRole('radio',{name:channels[configuration.mode],exact:true});
    assert.equal(await selected.getAttribute('aria-checked'),'true');
    assert.equal(await page.getByRole('button',{name:'下一步：查漏',exact:true}).isDisabled(),true);
    assert.deepEqual(await lookupCalls(page),[]);assert.deepEqual(await publishCalls(page),[]);
  }
});

offline('同户切换网页、混合、API保留商品勾选和原始来源，不重复查漏或发布',async t=>{
  const page=await pageFor(t);await lookup(page);
  await page.getByRole('checkbox',{name:'选择商品 '+productA2,exact:true}).uncheck();
  const originalReads=await lookupCalls(page);
  for(const mode of ['hybrid','api','web']){
    await page.getByRole('combobox',{name:'切换接入方式'}).selectOption(mode);
    assert.match(await step(page),/3.*筛选/);
    assert.equal(await page.getByRole('checkbox',{name:'选择商品 '+productA,exact:true}).isChecked(),true);
    assert.equal(await page.getByRole('checkbox',{name:'选择商品 '+productA2,exact:true}).isChecked(),false);
    assert.match(await page.locator('.qc-finding-source').innerText(),/千川网页登录/);
    assert.doesNotMatch(await page.locator('.qc-finding-source').innerText(),/联合核对|千川 API/);
    assert.deepEqual(await lookupCalls(page),originalReads);assert.deepEqual(await publishCalls(page),[]);
  }
});

offline('不同投放户切模式返回接入步骤，清单、选中号和查漏结果互相隔离',async t=>{
  const page=await pageFor(t,{apiOwner:ownerB});await lookup(page);
  await page.getByRole('checkbox',{name:'选择商品 '+productA2,exact:true}).uncheck();
  await page.getByRole('combobox',{name:'切换接入方式'}).selectOption('api');
  await page.getByRole('region',{name:'选择接入方式',exact:true}).waitFor();
  assert.match(await step(page),/1.*登录与接入/);assert.equal((await lookupCalls(page)).length,1);
  await lookup(page);
  const products=page.getByRole('region',{name:'选择处理商品',exact:true});
  assert.equal(await products.getByRole('checkbox',{name:'选择商品 '+productB,exact:true}).isChecked(),true);
  assert.equal(await products.getByRole('checkbox',{name:'选择商品 '+productA,exact:true}).count(),0);
  const reads=await lookupCalls(page);assert.deepEqual(reads.map(r=>r.payload.expected_account_id || r.payload.expected_advertiser_id),[ownerA,ownerB]);
  assert.deepEqual(reads[1].payload.account_ids,['other']);assert.deepEqual(reads[1].payload.shop_products.map(p=>p.id),[productB]);
  assert.deepEqual(await publishCalls(page),[]);
});

for(const mode of ['web','hybrid']){
  offline(channels[mode]+'按查漏、筛选、设置、核对逐步前进；混合也只准备网页发布',async t=>{
    const page=await pageFor(t,{mode});await lookup(page);await settings(page);
    assert.equal(await page.getByLabel('共用日预算（元）').isVisible(),true);
    assert.equal(await page.getByRole('button',{name:'开始批量建计划',exact:true}).isVisible().catch(()=>false),false);
    await webReview(page);
    assert.match(await page.locator('[aria-label="本次创建摘要"]').innerText(),/千川网页登录/);
    assert.equal(await page.getByRole('button',{name:'确认通过 API 创建计划',exact:true}).count(),0);
    assert.equal((await lookupCalls(page)).length,1);assert.deepEqual(await publishCalls(page),[]);
    assert.equal((await calls(page)).filter(c=>c.service==='qianchuan' && ['accounts','preview'].includes(c.action)).length,0);
    assert.equal((await calls(page)).filter(c=>c.service==='qianchuan_workbench_batch' && c.action==='preview').length,0);
  });
}

offline('API设置直接可见，下一步只读生成预览，切换方式清除旧确认',async t=>{
  const page=await pageFor(t,{mode:'api'});await lookup(page);await settings(page);
  const budget=page.getByLabel('每条日预算（元）');await budget.waitFor();
  assert.equal(await budget.isVisible(),true);
  assert.equal(await budget.evaluate(el=>!!el.closest('details')),false);
  assert.equal((await calls(page)).filter(c=>c.service==='qianchuan' && c.action==='accounts').length,1);
  await budget.fill('300');await page.getByLabel('综合营销 ROI 目标').fill('7.99');
  await page.getByRole('button',{name:'下一步：核对并执行',exact:true}).click();
  const confirm=page.getByRole('button',{name:'确认通过 API 创建计划',exact:true});await confirm.waitFor();
  assert.match(await step(page),/5.*批量建计划/);
  assert.equal((await calls(page)).filter(c=>c.service==='qianchuan' && c.action==='preview').length,1);
  assert.deepEqual(await publishCalls(page),[]);
  await page.getByRole('combobox',{name:'切换接入方式'}).selectOption('web');
  assert.match(await step(page),/4.*计划设置/);assert.equal(await confirm.count(),0);
  await page.getByRole('combobox',{name:'切换接入方式'}).selectOption('api');
  assert.equal(await confirm.count(),0);assert.equal((await lookupCalls(page)).length,1);
  assert.equal((await calls(page)).filter(c=>c.service==='qianchuan' && c.action==='preview').length,1);
  assert.deepEqual(await publishCalls(page),[]);
});

offline('网页已保存的未开始预览切到混合方式可继续查看，切换不会重新查漏或发布',async t=>{
  const page=await pageFor(t);await lookup(page);await settings(page);await webReview(page);
  await page.getByRole('button',{name:'预览整批发布',exact:true}).click();
  await page.getByRole('progressbar',{name:'本批已发布进度'}).waitFor();
  const previewsBefore=(await calls(page)).filter(c=>c.service==='qianchuan_workbench_batch' && c.action==='preview');
  assert.equal(previewsBefore.length,1);assert.deepEqual(await publishCalls(page),[]);
  await page.getByRole('combobox',{name:'切换接入方式'}).selectOption('hybrid');
  assert.match(await step(page),/5.*批量建计划/);
  assert.equal(await page.getByRole('progressbar',{name:'本批已发布进度'}).isVisible(),true);
  assert.deepEqual(await publishCalls(page),[]);
  // Preview has become a saved task. Showing its confirmation is not submission consent.
  assert.deepEqual((await calls(page)).filter(c=>c.service==='qianchuan_workbench_batch' && c.action==='preview'),previewsBefore);
  assert.equal((await lookupCalls(page)).length,1);assert.deepEqual(await publishCalls(page),[]);
});
