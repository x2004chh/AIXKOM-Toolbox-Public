import assert from 'node:assert/strict';
import {after,before,test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync,mkdirSync,readFileSync} from 'node:fs';
import {homedir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {appendLookupAccounts,checkedLookupAccounts,selectedLookupAccounts,selectionAfterDirectorySave} from '../src/qianchuanLookupAccounts.js';

test('a local directory preserves public handles, accepts optional names and rejects duplicate or truncated identities',()=>{
  const first={id:'Old',name:'旧号',official_name:'原始官方名称',verified_name:true};
  assert.deepEqual(appendLookupAccounts([first],'@New.Id 展示 名称\n\nOnly-ID'),[
    {id:'Old',name:'旧号'},{id:'New.Id',name:'展示 名称'},{id:'Only-ID',name:'Only-ID'}]);
  assert.deepEqual(checkedLookupAccounts([]),[]);
  assert.deepEqual(checkedLookupAccounts([first]),[first]);
  for(const invalid of ['https://example.invalid/abc','NAME…','name...','new 新号\nNew 另外一个','old 新名','@','好名字','alpha '+ '一'.repeat(101)])
    assert.throws(()=>appendLookupAccounts([first],invalid));
  const hundred=Array.from({length:100},(_,i)=>({id:'acc'+i,name:'acc'+i}));
  assert.throws(()=>appendLookupAccounts(hundred,'last'));
  assert.equal(selectedLookupAccounts(hundred,null).length,30);
  assert.deepEqual(selectedLookupAccounts(hundred,['ACC4','acc18']),['acc4','acc18']);
  assert.deepEqual(selectionAfterDirectorySave(hundred.slice(0,1),[],hundred),hundred.slice(1,31).map(a=>a.id));
  assert.deepEqual(selectionAfterDirectorySave(hundred,['acc1','acc10'],hundred.slice(3)),['acc10']);
});

const require=createRequire(import.meta.url);
const {build}=createRequire(require.resolve('vite/package.json'))('esbuild');
const bundled=path.join(homedir(),'.cache','codex-runtimes','codex-primary-runtime','dependencies','node','node_modules','playwright-core');
const pw=[process.env.PLAYWRIGHT_MODULE,'playwright','playwright-core',bundled].filter(Boolean).find(p=>{try{return !!require.resolve(p);}catch{return false;}});
const source=fileURLToPath(new URL('../src/',import.meta.url));
const app=`
import React,{useState,useCallback} from 'react';
import {createRoot} from 'react-dom/client';
import QianchuanAccountLookup from './QianchuanAccountLookup';
import useLibrary from './useQianchuanLookupLibrary';
const flow=window.lookupFixture;
const shops=flow?.products || [{id:'2000000000000004012',name:'商品一'}];
const defaults=[{id:'oldA',name:'原号一'},{id:'oldB',name:'原号二'}];
const registries={'11111':defaults,'22222':[]},selections={'11111':flow?defaults.map(a=>a.id):['oldA'],'22222':[]};
const excluded=new Set();
window.recorded=[];
async function call(service,action,payload){
  window.recorded.push({service,action,payload});
  const owner=payload.owner || '';
  const reply=data=>({ok:true,data});
  if(service==='qianchuan_lookup_settings'){
    if(action==='authors')selections[owner]=[...payload.authors];
    if(action==='exclude'){
      if(window.failExclusion)return {ok:false,error:'本机清单暂时无法写入'};
      for(const id of payload.product_ids)excluded.add(id);
    }
    return reply({authors:selections[owner] || [],product_ids:[],excluded_products:[...excluded].map(id=>({id})),other_lists:[],
      ...(flow?{catalog:flow.catalog===false?null:{items:shops},last_review:flow.saved || null,plan_import:flow.imported || null}:{})});
  }
  if(service==='qianchuan_existing_plan' && action==='status')return reply(null);
  if(flow && (service==='qianchuan' && action==='lookup_plans' || service==='qianchuan_workbench_lookup' && ['scan','dual'].includes(action))){
    const source=action==='dual'?'dual':action==='scan'?'web':'api',rows=flow[source] || flow.web;
    return reply({advertiser_id:payload.expected_account_id || payload.expected_advertiser_id,scope:source+' 只读范围',
      complete:true,source_scopes:source==='dual'?(flow.dualScopes || {API:'API 范围',千川后台:'网页范围'}):undefined,
      items:payload.shop_products.map(p=>rows.find(r=>r.id===p.id)).filter(Boolean)});
  }
  if(service==='qianchuan_workbench_lookup'){
    if(window.hold?.action===action && window.hold.owner===owner){
      window.hold=null;await new Promise(resolve=>window.releaseDirectory=resolve);window.releaseDirectory=null;
    }
    if(action==='accounts')return reply({accounts:registries[owner] || []});
    if(action==='save_accounts'){
      const previous=registries[owner] || [];
      registries[owner]=payload.accounts.map(a=>({...a,official_name:'',verified_name:false}));
      selections[owner]=[...(selections[owner] || []).filter(id=>payload.accounts.some(a=>a.id===id)),
        ...payload.accounts.filter(a=>!previous.some(b=>b.id===a.id)).map(a=>a.id)].slice(0,30);
      return reply({accounts:registries[owner]});
    }
    if(action==='scan'){
      const directory=registries[payload.expected_account_id];
      const accounts=directory.map(a=>({id:a.id,status:'missing',plan_ids:[]}));
      return reply({advertiser_id:payload.expected_account_id,complete:true,items:shops.map(p=>({...p,
        product_plans:{status:'listed',plan_ids:['2000000000000001601']},accounts:accounts.filter(a=>payload.account_ids.includes(a.id)),
        coverage_accounts:accounts,coverage_account_ids:directory.map(a=>a.id)}))});
    }
  }
  throw Error('unexpected bridge call '+service+'/'+action);
}
const act=async(_,work)=>{try{await work();}catch(e){window.fixtureError=e.message;}};
function App(){
  const [owner,setOwner]=useState('11111'),[epoch,remount]=useState(0),[groups,setGroups]=useState({});
  const [channel,setChannel]=useState(flow?.channel || 'web'),[step,setStep]=useState('lookup');
  const library=useLibrary(owner,true,call);
  const capture=useCallback(data=>{window.batch=data;},[]);
  return <main><button onClick={()=>setOwner('11111')}>选择户一</button><button onClick={()=>setOwner('22222')}>选择户二</button>
    <button onClick={()=>remount(i=>i+1)}>重新打开查漏</button>
    {flow && <><button onClick={()=>setChannel('web')}>选择网页方式</button><button onClick={()=>setChannel('api')}>选择API方式</button>
      <button onClick={()=>setChannel('hybrid')}>选择混合方式</button></>}
    <QianchuanAccountLookup key={owner+'-'+epoch+'-'+library.loaded} active scope={owner} owner={owner} apiAccount={flow && flow.apiReady!==false?owner:''} ready={library.loaded}
      channel={channel} workflowStep={flow?step:undefined} onWorkflowStep={s=>{window.workflowEvents=[...(window.workflowEvents || []),s];setStep(s);}}
      webReady={flow?.webReady!==false} busy={false} reading={false} runRead={act} run={act} call={call} shop={shops.filter(row=>!library.excluded.has(row.id))} library={library} onBatchSource={capture}
      onExclude={flow?(ids=>library.changeExclusions('exclude',ids)):undefined}
      onInvalidate={()=>{window.invalidations=(window.invalidations||0)+1;}} onPrepare={draft=>window.prepared=draft}
      independentIds={groups[owner]||[]} onIndependent={ids=>setGroups(old=>({...old,[owner]:ids}))}/></main>;
}
createRoot(document.querySelector('#root')).render(<App/>);
`;
let browser,bundle;
before(async()=>{
  if(!pw)return;
  const installed=path.join(process.env.ProgramFiles || '','Google','Chrome','Application','chrome.exe');
  browser=await require(pw).chromium.launch({headless:true,executablePath:process.env.CHROMIUM_EXECUTABLE || (existsSync(installed)?installed:undefined)});
  const output=await build({stdin:{contents:app,loader:'jsx',resolveDir:source},write:false,bundle:true,format:'iife',
    resolveExtensions:['.mjs','.js','.jsx','.json'],define:{'process.env.NODE_ENV':'"production"'},logLevel:'silent'});
  bundle=output.outputFiles[0].text;
});
after(async()=>{await browser?.close();});
const offline=(title,fn)=>test(title,{skip:pw?false:'Requires local Playwright and Chromium'},fn);
async function open(t,hold=null,flow=null){
  const context=await browser.newContext({serviceWorkers:'block'});
  t.after(()=>context.close());
  await context.route('**/*',route=>route.abort());
  const page=await context.newPage();
  await page.setContent('<html lang="zh-CN"><meta charset="utf-8"><body class="app light"><div id="root" class="qc-page qc-body"></div></body></html>');
  await page.evaluate(([pending,seed])=>{window.hold=pending;window.lookupFixture=seed;},[hold,flow]);await page.addScriptTag({content:bundle});page.setDefaultTimeout(5000);return page;
}
const manage=p=>p.getByRole('button',{name:'管理抖音号',exact:true});
const picker=(p,id)=>p.locator('.qc-authors label').filter({hasText:id}).getByRole('checkbox');

offline('account manager is keyboard accessible and fits the light and dark workbench',async t=>{
  const page=await open(t);
  await page.addStyleTag({content:readFileSync(path.join(source,'style.css'),'utf8')+'\n'+readFileSync(path.join(source,'qianchuan.css'),'utf8')});
  await page.setViewportSize({width:1050,height:800});
  await manage(page).focus();await page.keyboard.press('Enter');
  const editor=page.getByRole('form',{name:'管理抖音号'}),field=editor.getByLabel('新增抖音号');
  await field.fill('@oldA 原号');await editor.getByRole('button',{name:'保存账号列表'}).click();
  await editor.getByRole('alert').filter({hasText:'已在列表中'}).waitFor();
  await field.fill('@AIX.New 新账号\nOther');
  const backgrounds=[];
  for(const mode of ['light','dark']){
    await page.locator('body').evaluate((el,name)=>el.className='app '+name,mode);
    const bounds=await editor.evaluate(el=>({width:el.clientWidth,content:el.scrollWidth,
      background:getComputedStyle(el).backgroundColor,field:getComputedStyle(el.querySelector('textarea')).backgroundColor}));
    assert.ok(bounds.width>350 && bounds.content<=bounds.width);assert.notEqual(bounds.field,bounds.background);
    backgrounds.push(bounds.background);
    if(process.env.QC_LOOKUP_QA_SHOTS){
      mkdirSync(process.env.QC_LOOKUP_QA_SHOTS,{recursive:true});
      await page.locator('.qc-step').filter({has:editor}).screenshot({path:path.join(process.env.QC_LOOKUP_QA_SHOTS,'account-manager-'+mode+'.png')});
    }
  }
  assert.notEqual(backgrounds[0],backgrounds[1]);
  assert.equal(await page.evaluate(()=>window.recorded.filter(r=>r.action==='save_accounts').length),0);
});

offline('one save registers multiple handles, preserves deselections and sends their exact IDs to lookup and independent plans',async t=>{
  const page=await open(t);
  await manage(page).click();await page.getByLabel('新增抖音号').fill('@Ad_New 新号\nAnother');
  await page.getByRole('button',{name:'保存账号列表'}).click();
  assert.equal(await picker(page,'新号').isChecked(),true);assert.equal(await picker(page,'原号二').isChecked(),false);
  assert.equal(await picker(page,'Another').isChecked(),true);
  await page.getByRole('checkbox',{name:'为新号单独建计划'}).check();
  await page.getByRole('button',{name:'一键查漏'}).click();
  await page.getByRole('heading',{name:'筛选并排除商品'}).waitFor();
  assert.deepEqual(await page.evaluate(()=>window.recorded.find(r=>r.action==='scan').payload.account_ids),['oldA','Ad_New','Another']);
  await page.getByRole('button',{name:'下一步：设置计划（1款）'}).click();
  const prepared=await page.evaluate(()=>window.prepared);
  assert.deepEqual(prepared.independent_account_ids,['Ad_New']);assert.deepEqual(prepared.rows[0].target_account_ids,['oldA','Ad_New','Another']);
  assert.deepEqual(prepared.rows[0].coverage_account_ids,['oldA','oldB','Ad_New','Another']);
  await page.getByRole('button',{name:'返回查漏条件'}).click();
  await manage(page).click();await page.getByRole('button',{name:'移除 Ad_New',exact:true}).click();
  await page.getByRole('button',{name:'保存账号列表'}).click();
  await page.getByRole('heading',{name:'筛选并排除商品'}).waitFor({state:'hidden'});
  assert.deepEqual(await page.evaluate(()=>window.batch.independent_account_ids),[]);
  await page.getByRole('button',{name:'重新打开查漏'}).click();
  assert.equal(await picker(page,'Another').isChecked(),true);assert.equal(await picker(page,'原号二').isChecked(),false);
  assert.equal(await picker(page,'Ad_New').count(),0);
  assert.equal(await page.evaluate(()=>window.fixtureError),undefined);
});

offline('an empty owner can add or remove its last handle; a delayed save cannot change the newly selected owner',async t=>{
  const page=await open(t);
  await manage(page).click();await page.getByLabel('新增抖音号').fill('LocalAA');
  await page.evaluate(()=>window.hold={action:'save_accounts',owner:'11111'});
  await page.getByRole('button',{name:'保存账号列表'}).click();
  await page.waitForFunction(()=>typeof window.releaseDirectory==='function');
  await page.getByRole('button',{name:'选择户二'}).click();
  assert.equal(await picker(page,'LocalAA').count(),0);
  await page.evaluate(()=>window.releaseDirectory());
  await page.getByText(/当前列表为空/).waitFor();
  assert.equal(await page.getByRole('alert').count(),0);
  await manage(page).click();await page.getByLabel('新增抖音号').fill('LocalBB 户二');
  await page.getByRole('button',{name:'保存账号列表'}).click();assert.equal(await picker(page,'LocalBB').isChecked(),true);
  await manage(page).click();await page.getByRole('button',{name:'移除 LocalBB'}).click();
  await page.getByRole('button',{name:'保存账号列表'}).click();await page.getByText(/当前列表为空/).waitFor();
  assert.equal(await page.getByRole('button',{name:'一键查漏'}).isDisabled(),true);
  await page.getByRole('button',{name:'选择户一'}).click();assert.equal(await picker(page,'LocalAA').isChecked(),true);
  assert.equal(await picker(page,'户二').count(),0);
  assert.ok(await page.evaluate(()=>!window.recorded.some(r=>['scan','dual','api','publish'].includes(r.action))));
});

offline('late account loading does not replace an empty owner, and a successful empty response is loaded once',async t=>{
  const page=await open(t,{action:'accounts',owner:'11111'});
  await page.waitForFunction(()=>typeof window.releaseDirectory==='function');
  await page.getByRole('button',{name:'选择户二'}).click();await page.evaluate(()=>window.releaseDirectory());
  await page.getByText(/当前列表为空/).waitFor();
  await manage(page).click();
  assert.equal(await picker(page,'原号一').count(),0);
  assert.equal(await page.evaluate(()=>window.recorded.filter(r=>r.action==='accounts' && r.payload.owner==='22222').length),1);
});

const products=['休闲外套','黑色西裤','加厚针织衫','工装夹克','灯芯绒衬衫'].map((name,i)=>({name,id:String(3800000000000000000n+BigInt(i))}));
const planA='190000010000001',planB='190000010000002';
const account=(id,status,plan_ids=[])=>({id,status,plan_ids});
const statuses=[
  [account('oldA','missing'),account('oldB','missing')],[account('oldA','missing'),account('oldB','missing')],
  [account('oldA','covered',[planA]),account('oldB','missing')],
  [account('oldA','covered',[planA]),account('oldB','covered',[planB])],
  [account('oldA','review'),account('oldB','review')]
];
const web=products.map((p,i)=>({...p,accounts:statuses[i],product_plans:{status:['none','none','listed','listed','review'][i],
  plan_ids:statuses[i].flatMap(a=>a.plan_ids)},repair_options:i===2?[{advertiser_id:'11111',plan_id:planA,source_account_id:'oldA',target_account_id:'oldB'}]:[]}));
const api=web.map((row,i)=>i===4?{...row,accounts:statuses[0],product_plans:{status:'none',plan_ids:[]}}:row);
const fixture={products,web,api};
const heading=p=>p.getByRole('heading',{name:'筛选并排除商品'});
const rowChoice=(p,i)=>p.getByRole('checkbox',{name:'选择商品 '+products[i].id,exact:true});
const nextButton=(p,n)=>p.getByRole('button',{name:'下一步：设置计划（'+n+'款）',exact:true});
const liveReads=p=>p.evaluate(()=>window.recorded.filter(r=>['scan','dual','lookup_plans','import'].includes(r.action)));
function savedRecord(){
  return {owner:'11111',at:25,scope:'原表记录范围',accounts:[{id:'oldA',name:'原号一'},{id:'oldB',name:'原号二'}],
    items:web.map((p,i)=>({...p,product_status:p.product_plans.status,plan_ids:p.product_plans.plan_ids,status:['missing','missing','partial','covered','review'][i]}))};
}

offline('lookup, source switching, per-product selection and next step use exactly the selected channel and verified handles',async t=>{
  const page=await open(t,null,fixture);
  await page.getByRole('button',{name:'一键查漏'}).click();await heading(page).waitFor();
  const src=page.locator('.qc-finding-source');
  assert.match(await src.innerText(),/本次结果来源.*千川网页登录/);
  assert.deepEqual((await liveReads(page)).map(x=>x.action),['scan']);
  for(const i of [0,1])assert.equal(await rowChoice(page,i).isChecked(),true);
  for(const i of [2,3,4])assert.equal(await rowChoice(page,i).isDisabled(),true);
  await page.getByText('分属不同计划',{exact:true}).waitFor();
  await page.getByRole('button',{name:'给已有计划补号和视频'}).waitFor();
  await rowChoice(page,0).uncheck();await page.getByRole('button',{name:'选择API方式'}).click();
  assert.match(await src.innerText(),/千川网页登录/);assert.equal(await rowChoice(page,0).isChecked(),false);
  assert.equal(await page.getByRole('button',{name:'给已有计划补号和视频'}).count(),0);
  assert.equal((await liveReads(page)).length,1);
  await page.getByRole('button',{name:'只复查待核对商品（1款）'}).click();
  await src.filter({hasText:'千川 API'}).waitFor();assert.match(await src.innerText(),/千川网页登录/);
  const calls=await liveReads(page);assert.deepEqual(calls.map(x=>x.action),['scan','lookup_plans']);
  assert.deepEqual(calls[1].payload.shop_products.map(p=>p.id),[products[4].id]);assert.equal(calls[1].payload.supplement,true);
  await nextButton(page,1).click();
  const draft=await page.evaluate(()=>window.prepared);assert.deepEqual(draft.rows.map(r=>r.id),[products[1].id]);
  assert.deepEqual(draft.rows[0].target_account_ids,['oldA','oldB']);assert.equal(draft.owner,'11111');
  assert.ok(await page.evaluate(()=>!window.recorded.some(r=>['prepare','publish','confirm','create'].includes(r.action))));
});

offline('hybrid explicitly uses both channels for the same owner, names the actual source, and never falls back when a connection is missing',async t=>{
  const page=await open(t,null,{...fixture,channel:'hybrid',dualScopes:{API:'唯一成功范围'}});
  await page.getByRole('button',{name:'一键查漏'}).click();await heading(page).waitFor();
  assert.deepEqual((await liveReads(page)).map(x=>[x.action,x.payload.expected_account_id]),[['dual','11111']]);
  assert.equal((await page.locator('.qc-finding-source').innerText()).trim(),'本次结果来源　千川 API');
  await page.getByRole('button',{name:'选择网页方式'}).click();assert.equal((await liveReads(page)).length,1);
  const unavailable=await open(t,null,{...fixture,channel:'hybrid',webReady:false});
  assert.equal(await unavailable.getByRole('button',{name:'一键查漏'}).isDisabled(),true);
  assert.equal((await liveReads(unavailable)).length,0);
  await unavailable.getByRole('button',{name:'选择API方式'}).click();await unavailable.getByRole('button',{name:'一键查漏'}).click();
  await heading(unavailable).waitFor();assert.deepEqual((await liveReads(unavailable)).map(x=>x.action),['lookup_plans']);
});

offline('a saved same-owner result continues offline, with no guessed source or repeated plan request; other owners cannot reuse it',async t=>{
  const page=await open(t,null,{...fixture,saved:savedRecord(),catalog:false,channel:'api',apiReady:false,webReady:false});
  await heading(page).waitFor();assert.match(await page.locator('.qc-finding-source').innerText(),/未记录方式.*已从本机恢复/);
  await page.getByRole('button',{name:'返回查漏条件'}).click();
  await page.getByRole('button',{name:/查看上次核对表/}).click();
  const modal=page.getByRole('dialog',{name:'已保存的计划核对表'});
  await modal.getByRole('button',{name:'继续选择处理商品'}).click();await heading(page).waitFor();
  await nextButton(page,2).click();assert.equal((await page.evaluate(()=>window.prepared)).rows.length,2);
  assert.equal((await liveReads(page)).length,0);
  await page.getByRole('button',{name:'选择户二'}).click();await heading(page).waitFor({state:'hidden'});
  assert.equal(await page.getByRole('button',{name:/下一步：设置计划/}).count(),0);
  assert.equal((await liveReads(page)).length,0);
});

offline('temporary deselection and permanent exclusions are independent; bulk exclusions can include covered and unresolved products',async t=>{
  const page=await open(t,null,fixture);
  await page.getByRole('button',{name:'一键查漏'}).click();await heading(page).waitFor();
  await rowChoice(page,0).uncheck();assert.equal((await page.evaluate(()=>window.recorded.filter(r=>r.action==='exclude'))).length,0);
  await page.getByRole('button',{name:'排除该商品 '+products[0].id,exact:true}).click();
  await page.getByRole('status').filter({hasText:'已排除 1 款'}).waitFor();
  await rowChoice(page,0).waitFor({state:'detached'});assert.equal(await rowChoice(page,1).isChecked(),true);
  await page.getByRole('button',{name:'批量排除',exact:true}).click();
  const select=i=>page.getByRole('checkbox',{name:'选择排除商品 '+products[i].id,exact:true});
  assert.equal(await select(1).isChecked(),false);
  await select(3).check();await select(4).check();await page.evaluate(()=>window.failExclusion=true);
  await page.getByRole('button',{name:'排除所选（2款）'}).click();await page.getByRole('alert').filter({hasText:'暂时无法写入'}).waitFor();
  assert.equal(await select(3).isChecked(),true);await page.evaluate(()=>window.failExclusion=false);
  await page.getByRole('button',{name:'排除所选（2款）'}).click();await page.getByRole('status').filter({hasText:'已排除 2 款'}).waitFor();
  assert.equal(await rowChoice(page,3).count(),0);assert.equal(await rowChoice(page,4).count(),0);
  await nextButton(page,1).click();assert.deepEqual((await page.evaluate(()=>window.prepared)).rows.map(p=>p.id),[products[1].id]);
  assert.equal((await liveReads(page)).length,1);
  await page.getByRole('button',{name:'重新打开查漏'}).click();await page.getByRole('button',{name:'一键查漏'}).click();await heading(page).waitFor();
  const reads=await liveReads(page);assert.deepEqual(reads.at(-1).payload.shop_products.map(p=>p.id),[products[1].id,products[2].id]);
});

offline('the selection and exclusion table fits both workbench themes and supports keyboard checkboxes',async t=>{
  const page=await open(t,null,fixture);await page.setViewportSize({width:1180,height:900});
  for(const style of ['style.css','qianchuan.css','qianchuanLookupResults.css'])
    await page.addStyleTag({content:readFileSync(path.join(source,style),'utf8')});
  await page.getByRole('button',{name:'一键查漏'}).click();await heading(page).waitFor();
  const panel=page.getByRole('region',{name:'选择处理商品'});
  await rowChoice(page,1).focus();await page.keyboard.press('Space');assert.equal(await rowChoice(page,1).isChecked(),false);
  const themes=[];
  for(const mode of ['light','dark']){
    await page.locator('body').evaluate((el,theme)=>el.className='app '+theme,mode);
    const metric=await panel.evaluate(el=>({width:el.clientWidth,content:el.scrollWidth,background:getComputedStyle(el).backgroundColor}));
    assert.ok(metric.width>700 && metric.content<=metric.width);themes.push(metric.background);
    if(process.env.QC_LOOKUP_QA_SHOTS){
      mkdirSync(process.env.QC_LOOKUP_QA_SHOTS,{recursive:true});
      await panel.screenshot({path:path.join(process.env.QC_LOOKUP_QA_SHOTS,'select-products-'+mode+'.png')});
    }
  }
  assert.notEqual(themes[0],themes[1]);
});
