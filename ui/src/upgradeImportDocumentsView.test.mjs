import assert from 'node:assert/strict';
import {before,after,test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdtemp,rm} from 'node:fs/promises';
import {homedir,tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';
const ui=fileURLToPath(new URL('../',import.meta.url)),require=createRequire(import.meta.url);
const bundled=path.join(homedir(),'.cache','codex-runtimes','codex-primary-runtime','dependencies','node','node_modules','playwright-core');
const playwright=[process.env.PLAYWRIGHT_MODULE,'playwright','playwright-core',bundled].filter(Boolean).find(id=>{try{return !!require.resolve(id);}catch{return false;}});
const entryUrl='/src/__r18b_test.jsx',entryPath=path.join(ui,entryUrl.slice(1)).replaceAll('\\','/');
const entry=`import React from 'react';import {createRoot} from 'react-dom/client';import UpgradeImport from './UpgradeImportWizard.jsx';
window.calls=[];window.refreshes=0;
const rows={qianchuan:[],settings:[{id:'theme',table:'preferences.json',key:'theme',payload:'dark',selected:true,applicable:true},{id:'output',table:'session.json',key:'output',payload:'C:/missing',reason:'路径不存在',selected:false,applicable:true}],watermarks:[{id:'asset',table:'watermarks.json',key:'mark',payload:{name:'Mark'},conflict:true,applicable:true},{id:'preset',table:'watermark_presets.json',key:'preset',payload:{name:'Preset'},dependencies:['asset'],applicable:true}],platform_rules:[{id:'rule',table:'platform_rules.json',key:'shop',payload:{width:800,height:900,max_kb:300},applicable:true,conflict:true}]};
async function call(method,...args){window.calls.push([method,...args]);if(method==='upgrade_import_categories')return ['qianchuan','settings','watermarks','platform_rules'].map(id=>({id,name:id,available:true}));if(method==='upgrade_import_list')return rows[args[0]];return {phase:'pending',source:'synthetic'};}
function Ready(){React.useEffect(()=>{window.fixtureReady=true;},[]);return null;}
createRoot(document.getElementById('root')).render(<><UpgradeImport call={call} ready onApplied={async()=>{await call('bootstrap');window.refreshes++;}}/><Ready/></>);`;
let server,browser,cache,base;
before(async()=>{
 assert.ok(playwright,'Local Playwright required');cache=await mkdtemp(path.join(tmpdir(),'aixkom-r18b-ui-'));
 server=await createServer({root:ui,configFile:false,cacheDir:cache,server:{host:'127.0.0.1',port:0},plugins:[{name:'r18b-fixture',enforce:'pre',resolveId(id){if(id===entryUrl||id===entryPath)return entryPath;},load(id){if(id===entryPath)return entry;},configureServer(vite){vite.middlewares.use('/fixture',(_,res)=>{res.setHeader('content-type','text/html; charset=utf-8');res.end('<!doctype html><meta charset="utf-8"><div id="root"></div><script type="module" src="'+entryUrl+'"></script>');});}}]});
 await server.listen();base='http://127.0.0.1:'+server.httpServer.address().port;
 const chrome=path.join(process.env.ProgramFiles||'','Google','Chrome','Application','chrome.exe');browser=await require(playwright).chromium.launch({headless:true,executablePath:process.env.CHROMIUM_EXECUTABLE||(existsSync(chrome)?chrome:undefined)});
});
after(async()=>{await browser?.close();await server?.close();if(cache)await rm(cache,{recursive:true,force:true,maxRetries:2});});
async function fixture(t){const context=await browser.newContext({serviceWorkers:'block'});t.after(()=>context.close());await context.route('**/*',route=>route.request().url().startsWith(base+'/')?route.continue():route.abort());const page=await context.newPage();page.setDefaultTimeout(6000);await page.goto(base+'/fixture');
  await page.waitForFunction(()=>window.fixtureReady);
  assert.equal(await page.getByRole('dialog').count(),0);
  assert.deepEqual(await page.evaluate(()=>window.calls),[]);
  await page.evaluate(()=>window.dispatchEvent(new Event('aixkom-upgrade-import')));
  await page.getByRole('combobox').waitFor();return page;}
test('three categories retain conflict defaults and apply refreshes without closing pending work',async t=>{
 const page=await fixture(t);await page.getByRole('combobox').selectOption('settings');await page.getByText('路径不存在',{exact:false}).waitFor();
 assert.equal(await page.getByRole('checkbox').nth(0).isChecked(),true);assert.equal(await page.getByRole('checkbox').nth(1).isChecked(),false);
 await page.getByRole('button',{name:'确认所选内容'}).click();await page.waitForFunction(()=>window.refreshes===1);assert.equal(await page.getByRole('dialog').count(),1);
 await page.getByRole('combobox').selectOption('platform_rules');await page.getByText('800×900',{exact:false}).waitFor();assert.equal(await page.getByRole('checkbox').isChecked(),false);await page.getByRole('checkbox').check();
 await page.getByRole('button',{name:'确认所选内容'}).click();await page.waitForFunction(()=>window.refreshes===2);
 assert.ok((await page.evaluate(()=>window.calls)).some(c=>c[0]==='upgrade_import_apply'&&c[1]==='platform_rules'&&c[2][0]==='rule'));
});
test('preset checkbox links its material and cancelling material unchecks preset',async t=>{
 const page=await fixture(t);await page.getByRole('combobox').selectOption('watermarks');await page.getByText('将一并勾选依赖素材',{exact:false}).waitFor();const boxes=page.getByRole('checkbox');assert.equal(await boxes.nth(0).isChecked(),false);
 await boxes.nth(1).check();assert.equal(await boxes.nth(0).isChecked(),true);await boxes.nth(0).uncheck();assert.equal(await boxes.nth(1).isChecked(),false);
 await boxes.nth(1).check();await page.getByRole('button',{name:'确认所选内容'}).click();await page.waitForFunction(()=>window.refreshes===1);assert.deepEqual(await page.evaluate(()=>window.calls.find(c=>c[0]==='upgrade_import_apply')),['upgrade_import_apply','watermarks',['asset','preset']]);
});
