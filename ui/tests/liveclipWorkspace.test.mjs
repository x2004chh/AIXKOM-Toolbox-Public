
import assert from 'node:assert/strict';
import {after, before, test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdtemp, rm} from 'node:fs/promises';
import {homedir, tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';
import {fixtureMarker, readyCapability} from './liveclipFixture.mjs';

const require = createRequire(import.meta.url);
const ui = fileURLToPath(new URL('../', import.meta.url));
const entryUrl = '/src/modules/liveclip/__liveclip_workspace_test.jsx';
const entryPath = path.join(ui, entryUrl.slice(1)).replaceAll('\\', '/');
const localPlaywright = path.join(homedir(), '.cache', 'codex-runtimes',
  'codex-primary-runtime', 'dependencies', 'node', 'node_modules', 'playwright-core');
const entry = `
import React from 'react';
import {createRoot} from 'react-dom/client';
import {ToolPages} from '../../ToolDirectory.jsx';
import SourceAuthorizationForm from './SourceAuthorizationForm.jsx';
import {createBridge} from '../../bridge/runtime.js';
import {makeFixture, readyCapability} from '../../../tests/liveclipFixture.mjs';

const fixture = makeFixture({long: !!window.options.long});
const legacyBridge = createBridge({host: window, isTauri: () => window.isTauri, requestId: () => 'offline',
  invoke: (_, {request: {method, args}}) => fixture.wire(method, ...args)});
window.pywebview = {api: Object.fromEntries(['liveclip_status', 'launch_liveclip', 'open_liveclip_videos']
  .map(method => [method, async (...args) => {
    const reply = await fixture.wire(method, ...args);
    return reply.ok ? (method === 'liveclip_status' ? reply.data : {ok:true}) : reply;
  }]))};
const call = async (method, ...args) => {
  if (window.options.confirmStale && method === 'liveclip_observe_room') {
    return {state:'live', actual_quality:'1080p', confirmation_required:false};
  }
  if (window.options.confirmStale && method === 'liveclip_start_recording') {
    window.recordingConfirmationCalls = (window.recordingConfirmationCalls || 0) + 1;
    return new Promise((_, reject) => {window.finishRecordingConfirmation = reject;});
  }
  if (['liveclip_status','launch_liveclip','open_liveclip_videos'].includes(method)) return legacyBridge.call(method, ...args);
  const result = await fixture.wire(method, ...args);
  if (!result.ok) throw Object.assign(new Error(result.error), result);
  return result.data;
};
window.fixture = fixture;
function App() {
  const [active, setActive] = React.useState('liveclip');
  const [mounted, setMounted] = React.useState(true);
  const [ready, setReady] = React.useState(window.options.ready !== false);
  const [capability, setCapability] = React.useState(window.options.capability);
  window.setLiveclipCapability = setCapability;
  return <>
    <button onClick={() => setActive('home')}>切到其他工具</button>
    <button onClick={() => setActive('liveclip')}>返回直播工具</button>
    <button onClick={() => setMounted(value => !value)}>切换挂载</button>
    <button onClick={() => setReady(true)}>接通宿主</button>
    <button onClick={() => setCapability(readyCapability)}>启用全部模拟能力</button>
    {mounted && <ToolPages activeId={active} call={call} ready={ready}
      moduleCapabilities={capability ? {liveclip:capability} : undefined} subscribeWake={fixture.subscribeWake}/>}
  </>;
}
if (window.options.authorization) {
  window.authorizationCalls = [];
  window.__TAURI_INTERNALS__ = {invoke(method, payload) {
    window.authorizationCalls.push({method, payload});
    return new Promise(resolve => {window.finishAuthorization = resolve;});
  }};
}
createRoot(document.querySelector('#root')).render(window.options.authorization
  ? <SourceAuthorizationForm action="grant" roomId="fixture-room" expectedRevision={0} onReceipt={() => {}}/>
  : <App/>);
`;

let browser, server, cache, baseUrl;
before(async () => {
  const playwright = [process.env.PLAYWRIGHT_MODULE, 'playwright', 'playwright-core', localPlaywright]
    .filter(Boolean).find(name => {
      try {return Boolean(require.resolve(name));} catch {return false;}
    });
  assert.ok(playwright, 'The local frontend test prerequisites include Playwright');
  cache = await mkdtemp(path.join(tmpdir(), 'l9-liveclip-vite-'));
  server = await createServer({
    root: ui, configFile: false, cacheDir: cache, logLevel: 'error',
    optimizeDeps: {noDiscovery: true, include: [
      'react', 'react-dom/client', 'lucide-react', '@astryxdesign/core/Button', '@tauri-apps/api/core', '@tauri-apps/api/event',
    ]},
    server: {host: '127.0.0.1', port: 0},
    plugins: [{
      name: 'liveclip-workspace-test', enforce: 'pre',
      resolveId(id) {if (id === entryPath || id === entryUrl) return entryPath;},
      load(id) {if (id === entryPath) return entry;},
      configureServer(vite) {
        vite.middlewares.use('/fixture-preview.webm', (_, response) => {response.statusCode = 404; response.end();});
        vite.middlewares.use('/liveclip-test', (_, response) => {
          response.setHeader('content-type', 'text/html; charset=utf-8');
          response.end('<!doctype html><meta charset="utf-8"><div id="root"></div><script type="module" src="' +
            entryUrl + '"></script>');
        });
      },
    }],
  });
  await server.listen();
  baseUrl = 'http://127.0.0.1:' + server.httpServer.address().port;
  const chrome = path.join(process.env.ProgramFiles || '', 'Google', 'Chrome', 'Application', 'chrome.exe');
  browser = await require(playwright).chromium.launch({
    headless: true, executablePath: process.env.CHROMIUM_EXECUTABLE || (existsSync(chrome) ? chrome : undefined),
  });
});

after(async () => {
  await browser?.close();
  await server?.close();
  if (cache) await rm(cache, {recursive: true, force: true, maxRetries: 2});
  // The uniquely named JSX entry is a Vite virtual module. It is never written to src.
  assert.equal(existsSync(entryPath), false);
});

async function open(t, options = {}) {
  const context = await browser.newContext({serviceWorkers: 'block'});
  t.after(() => context.close());
  await context.route('**/*', route => route.request().url().startsWith(baseUrl + '/') ? route.continue() : route.abort());
  await context.addInitScript(settings => {
    window.options = settings;
    window.isTauri = settings.tauri !== false;
  }, {capability: readyCapability, ...options});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  page.setDefaultTimeout(10000);
  await page.goto(baseUrl + '/liveclip-test');
  return page;
}

function button(page, name) {return page.getByRole('button', {name, exact: true});}
function heading(page, name) {return page.getByRole('heading', {name, exact: true});}
async function step(page, name) {await page.evaluate(value => window.fixture.advance(value), name);}
async function methods(page) {return page.evaluate(() => window.fixture.calls.map(call => call[0]));}
async function noImplicitCancel(page) {assert.ok(!(await methods(page)).includes('liveclip_cancel_checked'));}

const legacyCases = [
  ['missing capability', {capability: null}],
  ['deferred', {capability: {...readyCapability, state: 'deferred'}}],
  ['unavailable', {capability: {...readyCapability, state: 'unavailable'}}],
  ['L10a available', {capability: {state: 'available'}}],
  ['unknown contract', {capability: {...readyCapability, ui_contract: 2}}],
  ['Python even if a builtin marker is present', {tauri: false}],
];
for (const [name, options] of legacyCases) {
  test('legacy entry retains the original three calls with ' + name, async t => {
    const page = await open(t, options);
    const start = button(page, '打开录制与切片');
    await start.waitFor();
    assert.ok(await page.getByText('录制与剪辑在独立工作窗口操作。', {exact: false}).isVisible());
    await start.click();
    await page.getByRole('status').getByText('已请求打开工作窗口。', {exact: false}).waitFor();
    await button(page, '打开录像文件夹').click();
    await page.getByRole('alert').getByText('录像文件夹尚未创建').waitFor();
    assert.deepEqual(await page.evaluate(() => window.fixture.calls), [
      ['liveclip_status'], ['launch_liveclip'], ['liveclip_status'], ['open_liveclip_videos'],
    ]);
  });
}

test('a ready builtin waits for its host and degrades missing read and picker capabilities', async t => {
  const page = await open(t, {ready: false, capability: {...readyCapability, features: {}}});
  await page.getByText('正在检查直播组件…').waitFor();
  assert.deepEqual(await methods(page), []);
  await button(page, '接通宿主').click();
  await heading(page, '监控与录制').waitFor();
  await button(page, '录像与项目').click();
  await heading(page, '录像与项目').waitFor();
  assert.equal(await button(page, '导入本地素材').isDisabled(), true);
  await button(page, '导出与任务').click();
  await page.getByText('仅显示当前活动快照中的任务。').waitFor();
  await button(page, '设置').click();
  await heading(page, '工作区').waitFor();
  assert.equal(await button(page, '选择旧工作区并预览').isDisabled(), true);
  assert.ok((await methods(page)).every(method => ![
    'launch_liveclip', 'liveclip_status', 'liveclip_tasks', 'liveclip_project_work', 'liveclip_diagnostics',
    'liveclip_preview_media', 'liveclip_choose_local_media', 'liveclip_choose_legacy_root',
  ].includes(method)));
});

async function dropWorkspace(t, capability = readyCapability) {
  const page = await open(t, {capability});
  await button(page, '录像与项目').click();
  await button(page, '导入本地素材').waitFor();
  await page.evaluate(() => {
    window.dropCalls = [];
    window.__TAURI_INTERNALS__ = {async invoke(method, payload) {
      window.dropCalls.push({method, payload});
      if (method !== 'liveclip_drop_media') throw new Error('Unexpected command ' + method);
      if (payload.request.drop_id === 'expired') throw '拖入凭据已过期，请重新拖入。';
      return {
        imports: [{task_id:'media-first', display_name:'首场.mp4'}, {task_id:'media-last', display_name:'尾场.ts'}],
        skipped: [{display_name:'海报.png', message:'暂不支持这种素材格式'}],
      };
    }};
  });
  return page;
}

async function dropBatch(page, ticket) {
  await page.evaluate(dropId => {
    const detail = {paths:['C:/fixture-only/首场.mp4', 'C:/fixture-only/尾场.ts', 'C:/fixture-only/海报.png']};
    if (dropId) detail.drop_id = dropId;
    window.dispatchEvent(new CustomEvent('aixkom-files-dropped', {detail}));
  }, ticket);
}

async function checkDropCalls(page, tickets) {
  assert.deepEqual(await page.evaluate(() => window.dropCalls), tickets.map(drop_id => ({
    method:'liveclip_drop_media', payload:{request:{drop_id}},
  })));
  const calls = await methods(page);
  assert.ok(!calls.includes('liveclip_choose_local_media'));
  assert.ok(!calls.includes('liveclip_submit'));
}

test('dragging local recordings uses one native ticket for the full batch and reports skipped files', async t => {
  const page = await dropWorkspace(t);
  const hover = page.locator('.lc-dropzone.is-dragging');
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('aixkom-drag-state', {detail:{active:true}})));
  await hover.waitFor();
  await dropBatch(page, 'ticket1');
  await hover.waitFor({state:'hidden'});
  await page.getByText('暂不支持这种素材格式', {exact:false}).first().waitFor();
  await page.getByText('首场.mp4', {exact:false}).first().waitFor();
  await page.getByText('尾场.ts', {exact:false}).first().waitFor();
  await checkDropCalls(page, ['ticket1']);

  // Visited pages stay mounted. A hidden library must yield drops to the current tool.
  await button(page, '监控与录制').click();
  await heading(page, '监控与录制').waitFor();
  await dropBatch(page, 'outside-library');
  await button(page, '录像与项目').click();
  await button(page, '切到其他工具').click();
  await heading(page, '录像与项目').waitFor({state:'hidden'});
  await dropBatch(page, 'outside-liveclip');
  await checkDropCalls(page, ['ticket1']);
});

test('quick cut keeps a pending drop selected and exports only the checked sources', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page = await open(t,{capability});
  await page.evaluate(() => {
    window.cutCalls = [];
    const rows = [{task_id:'old',ordinal:0,display_name:'上一批.mp4',media_id:'old-edited',
      duration_ms:520000,state:'succeeded',created_at_ms:1}];
    window.__TAURI_INTERNALS__ = {async invoke(method, {request}) {
      if (method === 'liveclip_ai') return {config_id:'model-1',model:'本地测试',local:true};
      if (method === 'liveclip_drop_media') {
        const imports = Array.from({length:14},(_,i) => ({
          task_id:'task-' + i,ordinal:0,display_name:'12月' + (i+1) + '日·男装讲解.mp4',
          state:i === 0 ? 'queued' : 'succeeded',media_id:i ? 'media-' + i : null,
          duration_ms:i ? 7500000 : null,created_at_ms:200000 - i*1000,
        }));
        rows.unshift(...imports);
        return {imports,skipped:[]};
      }
      if (method !== 'liveclip_quick_cut') throw Error(method);
      if (request.action !== 'list') {window.cutCalls.push(request);return true;}
      return {imports:rows,output:'E:/测试/剪辑半成品',running:false,batch:null,
        rules:[{id:'rule-3',name:'男装商品讲解',version:3,min_duration_ms:10000,max_duration_ms:90000,
          duration_preference:{target_min_ms:20000,target_max_ms:55000,optimal_ms:35000,prefer_complete_product_explanation:true}}]};
    }};
  });
  await button(page,'录像与项目').click();
  await page.getByLabel('上一批.mp4').waitFor();
  await dropBatch(page,'batch14');
  await heading(page,'已选 14 条录像').waitFor();
  await page.getByText('一键自动剪辑',{exact:true}).click();
  assert.equal(await page.getByLabel('上一批.mp4').isChecked(),false);
  assert.equal(await page.getByLabel('12月1日·男装讲解.mp4').isChecked(),true);
  assert.ok(!(await page.locator('.lc-cut-table').innerText()).includes('media-1'));
  const aiChoice=page.getByLabel('本机 AI 补选');
  assert.equal(await aiChoice.isChecked(),true);
  await aiChoice.uncheck();
  assert.equal(await aiChoice.isChecked(),false);
  await aiChoice.check();
  await page.getByLabel('12月3日·男装讲解.mp4').uncheck();
  await button(page,'一键开始剪辑').click();
  const [call] = await page.evaluate(()=>window.cutCalls);
  assert.equal(call.action,'start');
  assert.equal(call.rule_version_id,'rule-3');
  assert.equal(call.local_ai,'model-1');
  assert.equal(call.sources.length,13);
  assert.deepEqual(call.sources[0],{task_id:'task-0',ordinal:0});
  assert.ok(!call.sources.some(s=>s.task_id==='task-2' || s.task_id==='old'));
});

test('guided editing stops after transcription and selection, then exports only the previewed batch', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page=await open(t,{capability});
  await page.evaluate(()=>{
    window.guided=[];
    const imports=['甲.mp4','乙.mp4'].map((display_name,i)=>({display_name,ordinal:0,
      task_id:'task'+i,state:'succeeded',media_id:'media'+i,created_at_ms:10000}));
    const items=imports.map(r=>({name:r.display_name,media_id:r.media_id,step:'done',saved:1}));
    const rules=[{name:'常规',version:2,id:'default',duration_preference:null},
      {name:'冬装',version:1,id:'selected',speech_cut:true,min_duration_ms:25000,max_duration_ms:65000,
        duration_preference:{target_min_ms:30000,target_max_ms:60000,optimal_ms:40000,
          min_sentence_count:2,prefer_complete_product_explanation:true}}];
    let batch=null;
    window.__TAURI_INTERNALS__={async invoke(method,{request}) {
      if (method==='liveclip_ai') return {config_id:'model',model:'本机模型',local:true};
      if (method!=='liveclip_quick_cut') throw Error(method);
      if (request.action==='list') return structuredClone({imports,rules,running:false,batch});
      window.guided.push(request);
      if (request.action==='subtitles') batch={id:'captions',complete:true,subtitles_only:true,items};
      if (request.action==='filter') batch={id:'filtered',complete:true,filter_only:true,grouped:true,
        rule_name:'冬装 · v1',items:items.map((r,index)=>({...r,step:'filtered',total:index+1,saved:0,
          screening:{rule_hits:index+1,excluded:0,ai_ok:0,ai_failed:0,ai_clips:0,ai_added:0,
            preferred:null,target_min_ms:null,target_max_ms:null},
          folder_name:r.name.split('.')[0],products:[{name:'待确认商品',count:index+1}]}))};
      if (request.action==='export') batch={...batch,filter_only:false,items:batch.items.map((r,i)=>({
        ...r,step:'done',saved:r.total,products:[{name:i===1?'直筒牛仔裤':'待确认商品',count:r.total}]}))};
      return true;
    }};
  });
  await button(page,'录像与项目').click();
  const phase=page.locator('.lc-cut-steps [aria-current=step]');
  await heading(page,'已选 2 条录像').waitFor();
  assert.match(await phase.innerText(),/转录字幕/);
  await button(page,'开始转录').click();
  await button(page,'开始筛选').waitFor();
  assert.match(await phase.innerText(),/选择规则筛选/);
  assert.deepEqual((await page.evaluate(()=>window.guided)).map(r=>r.action),['subtitles']);
  assert.equal(await page.locator('.lc-cut-duration').count(),0);
  await page.getByLabel('剪辑规则包').selectOption('selected');
  assert.equal(await page.locator('.lc-cut-duration').innerText(),
    '优先 30～60 秒 · 理想 40 秒 · 讲解完整、有卖点时可保留 25～65 秒。');
  await button(page,'开始筛选').click();
  await button(page,'导出半成品').waitFor();
  const summary=await page.getByRole('region',{name:'筛选结果'}).innerText();
  assert.match(summary,/未启用 AI，仅按规则筛选/);
  assert.doesNotMatch(summary,/秒占/);
  assert.equal(await page.locator('.lc-record-folder').count(),2);
  assert.match(await phase.innerText(),/导出半成品/);
  assert.deepEqual((await page.evaluate(()=>window.guided)).slice(1),[
    {action:'filter',batch_id:'captions',rule_version_id:'selected',local_ai:null}]);
  await button(page,'修改商品名').click();
  const name=page.getByLabel('乙.mp4 的商品名 待确认商品');
  await name.fill('../坏路径');
  assert.ok(await button(page,'导出半成品').isDisabled());
  await name.fill('直筒牛仔裤');
  await button(page,'完成修改').click();
  await page.getByLabel('甲.mp4',{exact:true}).check();
  assert.equal(await button(page,'导出半成品').count(),0);
  await button(page,'返回上批进度').click();
  await button(page,'导出半成品').click();
  await button(page,'返回上批进度').click();
  await heading(page,'曾导出 3 段半成品').waitFor();
  await button(page,'复用这批字幕').waitFor();
  assert.deepEqual((await page.evaluate(()=>window.guided)).slice(2),[
    {action:'export',batch_id:'filtered',renames:[{index:1,from:'待确认商品',to:'直筒牛仔裤'}]}]);
});

test('screening receipts distinguish AI responses, rule fallback, unused AI and historical exports', async t => {
  const capability={...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page=await open(t,{capability});
  await page.evaluate(()=>{
    const base={rule_hits:2,excluded:3,ai_ok:0,ai_failed:0,ai_clips:0,ai_added:0,
      preferred:1,target_min_ms:20000,target_max_ms:55000};
    const receipts=[{...base,ai_ok:4,ai_clips:2,ai_added:1},
      {...base,ai_ok:1,ai_failed:2,ai_clips:1},{...base,ai_failed:3},base,null];
    const items=receipts.map((screening,i)=>({name:'录像'+i+'.mp4',media_id:'media'+i,screening,
      step:'done',total:2,saved:2,rules_only:!!screening?.ai_failed}));
    items[0].picture_trims=[[276660,277300]];
    window.__TAURI_INTERNALS__={async invoke(method,{request}){
      if (method==='liveclip_ai') return {config_id:'model',model:'本机模型',local:true};
      if (method!=='liveclip_quick_cut' || request.action!=='list') throw Error(method);
      return {rules:[],imports:[],running:false,batch:{id:'past',complete:true,grouped:true,ai:true,
        rule_name:'男装商品讲解 · v3',items}};
    }};
  });
  await button(page,'录像与项目').click();
  await button(page,'返回上批进度').click();
  await heading(page,'曾导出 10 段半成品').waitFor();
  const summary=await page.getByRole('region',{name:'筛选结果'}).innerText();
  assert.match(summary,/已统计 4\/5 条录像/);
  assert.match(summary,/规则候选 8 段 · 排除 12 条字幕/);
  assert.match(summary,/本机 AI 完成 5 组，选中 3 段（含补选 1 段） · 5 组改用规则 · 1 条录像未调用 AI/);
  assert.match(summary,/最终选出 8 段 · 20～55 秒占 4 段/);
  const items=page.locator('.lc-cut-progress li[data-step]');
  assert.match(await items.nth(0).innerText(),/本机 AI 完成 4 组，选中 2 段（含补选 1 段）/);
    assert.match(await items.nth(0).innerText(),/片头缺画面，起点从 00:04:36.660 调整到 00:04:37.300/);
  assert.match(await items.nth(1).innerText(),/本机 AI 完成 1 组.*2 组改用规则/);
  assert.match(await items.nth(2).innerText(),/本机 AI 未完成 · 3 组改用规则/);
  assert.match(await items.nth(3).innerText(),/本机 AI 未调用/);
  assert.match(await items.nth(4).innerText(),/没有筛选统计，无法核实 AI 完成情况/);
});

test('paused grouped export can explicitly reuse the same recordings without automatically exporting', async t => {
  const capability={...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page=await open(t,{capability});
  await page.evaluate(()=>{
    window.reuseCalls=[];
    window.confirm=text=>{window.reusePrompt=text;return !!window.allowReuse;};
    const rules=[{name:'自定义',id:'next',version:1,min_duration_ms:8500,max_duration_ms:60000,
      duration_preference:{target_min_ms:18000,target_max_ms:42000,optimal_ms:30000}}];
    const items=['m1','m2'].map((media_id,i)=>({name:media_id+'.mp4',media_id,step:i?'render':'done',saved:1,total:i+1}));
    let batch={id:'earlier',grouped:true,complete:false,export_only:true,items};
    window.__TAURI_INTERNALS__={async invoke(method,{request}){
      if (method==='liveclip_ai') return {config_id:'model',model:'本机模型',local:true};
      if (method!=='liveclip_quick_cut') throw Error(method);
      if (request.action==='list') return structuredClone({rules,running:false,batch,imports:[]});
      window.reuseCalls.push(request);
      if (request.action==='subtitles') batch={id:'new',grouped:true,subtitles_only:true,complete:true,
        items:items.map(item=>({...item,step:'done'}))};
      return true;
    }};
  });
  await button(page,'录像与项目').click();
  await button(page,'继续导出').waitFor();
  await button(page,'复用这批字幕').click();
  assert.match(await page.evaluate(()=>window.reusePrompt),/当前队列将不再续跑.*半成品和原录像都会保留/);
  assert.deepEqual(await page.evaluate(()=>window.reuseCalls),[]);
  await page.evaluate(()=>{window.allowReuse=true;});
  await button(page,'复用这批字幕').click();
  await button(page,'开始筛选').waitFor();
  assert.equal(await page.locator('.lc-cut-duration').innerText(),'优先 18～42 秒 · 理想 30 秒 · 允许 8.5～60 秒');
  assert.deepEqual(await page.evaluate(()=>window.reuseCalls),[
    {action:'subtitles',sources:[{media_id:'m1'},{media_id:'m2'}],replace:'earlier'}]);
});

test('batch distinguishes recovered speech, uncertain words and missing audio without resubmission', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page = await open(t,{capability});
  await page.evaluate(() => {
    window.unexpectedWrites=[];
    window.__TAURI_INTERNALS__={async invoke(method,{request}){
      if (method==='liveclip_ai') return {config_id:'model-1',model:'本地测试',local:true};
      if (method!=='liveclip_quick_cut'||request.action!=='list') {
        window.unexpectedWrites.push(method);throw Error(method);
      }
      return {running:false,imports:[],rules:[],batch:{id:'one',rule_name:'仅转写字幕 · SRT',ai:false,
        subtitles_only:true,complete:true,items:[
          {name:'男装讲解.mp4',step:'done',windows:9,window_count:9,saved:1,backend:'cuda',filled:4,
            review_times:[[3604000,3609900]],gaps:[[10100,11200]]},
          {name:'旧的录像.mp4',step:'done',saved:1}] }};
    }};
  });
  await button(page,'录像与项目').click();
  await page.getByText('已从原声补回 4 处字幕',{exact:true}).waitFor();
  const uncertain=page.locator('.lc-review-times');
  await uncertain.getByText('建议听原声 · 1 条录像，1 处').click();
  await uncertain.getByText('男装讲解.mp4',{exact:true}).waitFor();
  await uncertain.getByText('01:00:04.000 – 01:00:09.900',{exact:true}).waitFor();
  assert.equal(await uncertain.getByText('旧的录像.mp4').count(),0);
  await page.getByText('缺音 00:00:10.100 – 00:00:11.200',{exact:true}).waitFor();
  assert.deepEqual(await page.evaluate(()=>window.unexpectedWrites),[]);
});

test('an active batch shows its own saved AI and rule choice after reopening the page', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page = await open(t,{capability});
  await page.evaluate(() => {
    window.liveReads=0;
    window.unexpectedWrites=[];
    window.__TAURI_INTERNALS__={async invoke(method,{request}){
      if (method==='liveclip_ai') return {config_id:'model-1',model:'本地测试',local:true};
      if (method==='liveclip_quick_cut'&&request.action!=='list')window.unexpectedWrites.push(request.action);
      if (method!=='liveclip_quick_cut'||request.action!=='list') throw Error(method);
      window.liveReads++;
      if (window.liveReads===2 || window.liveReads===3) throw Error('读取规则包失败');
      return {running:true,imports:[],rules:[{id:'v4',name:'其他规则',version:4}],
        batch:{id:'one',rule_name:'男装商品讲解 · v3',ai:true,complete:false,items:[
          {name:'男装讲解.mp4',step:'speech',speech_state:'running',windows:window.liveReads>3?6:5,window_count:9,saved:0,backend:'cuda'}]}};
    }};
  });
  await button(page,'录像与项目').click();
  const choice=page.getByLabel('本机 AI 补选');
  await choice.waitFor();
  assert.ok(await choice.isChecked() && await choice.isDisabled());
  await page.getByText('男装商品讲解 · v3',{exact:true}).waitFor();
  await page.locator('.lc-running-file').getByText('显卡转写 · 已保存 5/9 段',{exact:true}).waitFor();
  await page.getByText(/正在自动刷新进度/).waitFor();
  await page.locator('.lc-running-file').getByText('显卡转写 · 已保存 6/9 段',{exact:true}).waitFor();
  assert.equal(await page.getByText(/读取规则包失败/).count(),0);
  assert.deepEqual(await page.evaluate(()=>window.unexpectedWrites),[]);
});

test('local subtitle-only batch works without a rule pack, including pending imports, and never sends AI settings', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,quick_cut:{state:'available'}}};
  const page=await open(t,{capability});
  await page.evaluate(()=>{
    window.subCalls=[];
    window.__TAURI_INTERNALS__={async invoke(method,{request}) {
      if(method==='liveclip_ai')return {config_id:'model-1',model:'本地测试',local:true};
      if(method!=='liveclip_quick_cut')throw Error(method);
      if(request.action!=='list'){window.subCalls.push(request);return true;}
      const imports=['甲.mp4','乙.mp4'].map((display_name,i)=>({display_name,ordinal:0,
        task_id:'job-'+i,state:i?'queued':'succeeded',media_id:i?null:'media-1',created_at_ms:10000,
        resolution:i?null:'1088×1920'}));
      return {imports,output:'E:/测试/剪辑半成品',running:false,batch:null,rules:[]};
    }};
  });
  await button(page,'录像与项目').click();
  await page.getByText('1088×1920',{exact:true}).waitFor();
  await page.getByLabel('甲.mp4').check();
  await page.getByLabel('乙.mp4').check();
  await page.getByText('一键自动剪辑',{exact:true}).click();
  assert.ok(await button(page,'一键开始剪辑').isDisabled());
  await button(page,'开始转录').click();
  const [req]=await page.evaluate(()=>window.subCalls);
  assert.deepEqual(req,{action:'subtitles',sources:[{task_id:'job-0',ordinal:0},{task_id:'job-1',ordinal:0}],replace:null});
});

test('task history separates operation receipts, preserves active jobs and clears across pages', async t => {
  const capability = {...readyCapability,features:{...readyCapability.features,task_history:{state:'available'},quick_cut:{state:'available'}}};
  const page = await open(t,{capability});
  await page.evaluate(()=>{
    const jobs = Array.from({length:38},(_,i)=>({
      operation:i===37,minor:false,removed:false,
      task:{task_id:'job-'+i,revision:1,state:['running','queued','paused','failed'][i] || 'succeeded',kind:'import',
        error:i===3 ? {code:'verification_failed'} : null},
      title:i===37?'重试导入录像':'导入录像',
      names:[i===3?'2025年01月02日09时30分示例主播甲.mp4':'冬季男装直播第'+i+'场.mp4'],
      created_at_ms:1797695200000-i*30000,can_retry_minor:i===3,
      description:i===3?'旧版检查发现音视频异常，未记录具体位置。可尝试容错重试，原片保持不变。':null,
    }));
    jobs[6].task.state='failed';
    jobs[6].task.error={code:'verification_failed'};
    jobs[6].completed_later=true;
    window.historyRequests=[];
    window.__TAURI_INTERNALS__={async invoke(method,{request}){
      if(method==='liveclip_ai')return {};
      if(method==='liveclip_quick_cut')return {imports:[{...jobs[3].task,ordinal:0,display_name:jobs[3].names[0],
        error:'旧版检查发现音视频异常。'}],rules:[],batch:null};
      if(method!=='liveclip_task_history')throw new Error(method);
      if(request.action==='list')return structuredClone({items:jobs});
      window.historyRequests.push(request);
      if(request.action==='retry_minor')return {queued:true};
      const ids=request.targets.map(t=>t.task_id);
      for(const row of jobs)if(ids.includes(row.task.task_id))row.removed=request.action==='remove';
      return {changed:ids.length};
    }};
  });
  await button(page,'录像与项目').click();
  await button(page,'查看任务').click();
  const list=page.locator('.lc-jobs');
  await list.getByText('2025年01月02日09时30分示例主播甲.mp4').waitFor();
  assert.equal(await list.locator('.lc-job-row[data-state]').count(),1);
  assert.ok(!/job-3|import|verification_failed/.test(await list.innerText()));
  await button(page,'容错重试').click();
  await list.getByRole('button',{name:'取消',exact:true}).click();
  await button(page,'查看全部任务').click();
  assert.equal(await list.locator('input[type=checkbox]:disabled').count(),3);
  await list.getByLabel('任务状态').selectOption('resolved');
  await list.getByText(/同一原片后来已导入/).waitFor();
  assert.equal(await list.locator('.lc-job-row[data-state]').count(),1);
  assert.equal(await list.getByRole('button',{name:'重试任务'}).count(),0);
  await list.getByLabel('任务状态').selectOption('failed');
  assert.equal(await list.locator('.lc-job-row[data-state]').count(),1);
  await list.getByLabel('任务状态').selectOption('');
  await page.getByLabel('选择 导入录像 2025年01月02日09时30分示例主播甲.mp4').check();
  await page.getByLabel('选择 导入录像 冬季男装直播第4场.mp4').check();
  await button(page,'移除选中（2）').click();
  await button(page,'确认移除').click();
  await list.getByText('已移除 2 条记录。').waitFor();
  await list.getByLabel('记录范围').selectOption('removed');
  await list.getByText('2025年01月02日09时30分示例主播甲.mp4').waitFor();
  await list.getByLabel('全选本页已结束任务').check();
  await button(page,'恢复选中（2）').click();
  await button(page,'确认恢复').click();
  await list.getByText('已恢复 2 条记录。').waitFor();
  await list.getByLabel('记录范围').selectOption('main');
  await button(page,'一键清除已结束').click();
  await button(page,'确认移除').click();
  await list.getByText('已移除 34 条记录。').waitFor();
  await list.getByText('共 3 条 · 仅已结束的记录可移除').waitFor();
  const actions=await page.evaluate(()=>window.historyRequests);
  assert.deepEqual(actions.map(a=>a.action),['remove','restore','remove']);
  assert.deepEqual(actions[0].targets.map(t=>t.task_id),['job-3','job-4']);
  assert.ok(actions.every(req=>req.targets.every(t=>!['job-0','job-1','job-2','job-37'].includes(t.task_id))));
});

test('library keeps cleared failures out of 17 ready recordings and restores or retries by revision', async t => {
  const capability = {...readyCapability, features: {...readyCapability.features,
    quick_cut: {state:'available'}, task_history: {state:'available'}}};
  const page = await open(t, {capability});
  await page.evaluate(() => {
    const imports = Array.from({length:27}, (_, i) => ({
      task_id:'import-'+i, ordinal:0, revision:i+2, display_name:'试播第'+i+'场.mp4',
      created_at_ms:200000-i*1000, state:i<17?'succeeded':'failed', removed:i>=17,
      media_id:i<17?'media-'+i:null, duration_ms:i<17?7200000:null, minor:false,
      can_retry:i>=17, can_retry_minor:i>=17, error:i<17?null:'画面检查失败',
    }));
    // Published recordings remain in the media index even when the library hides them.
    const wire = window.fixture.wire.bind(window.fixture);
    window.fixture.wire = async (method,...args) => method === 'liveclip_media'
      ? {ok:true,data:imports.filter(r=>r.media_id).map(r=>({media_id:r.media_id,sealed:true,duration_ms:r.duration_ms}))}
      : wire(method,...args);
    window.libraryCalls = [];
    window.__TAURI_INTERNALS__ = {async invoke(method,{request}) {
      if (method==='liveclip_ai') return {};
      if (method==='liveclip_quick_cut' && request.action==='list') {
        return structuredClone({imports,rules:[{id:'pack',name:'男装',version:1}],batch:null,running:false});
      }
      if (method!=='liveclip_task_history') throw new Error(method);
      window.libraryCalls.push(request);
      const target = t => imports.find(r=>r.task_id===t.task_id && r.revision===t.revision);
      if (request.action==='retry_minor') {
        Object.assign(target(request), {removed:false,revision:request.revision+1,state:'queued',
          error:null,can_retry:false,can_retry_minor:false});
        return {queued:true};
      }
      for (const t of request.targets) target(t).removed = request.action==='library_remove';
      return {changed:request.targets.length};
    }};
  });
  await button(page,'录像与项目').click();
  const library = page.locator('.lc-quick');
  const rows = library.locator('.lc-cut-row[data-state]');
  const calls = () => page.evaluate(()=>window.libraryCalls);
  await library.getByText('可剪辑 17 条',{exact:true}).waitFor();
  assert.equal(await rows.count(),17);
  assert.equal(await library.getByText(/条导入失败/).count(),0);
  await button(library,'已移除（10）').click();
  assert.equal(await rows.count(),10);
  assert.equal(await button(library,'开始转录').isDisabled(),true);
  await library.getByText('一键自动剪辑',{exact:true}).click();
  assert.equal(await button(library,'一键开始剪辑').isDisabled(),true);
  for (const i of [17,18]) await library.getByLabel('试播第'+i+'场.mp4').check();
  await button(library,'恢复选中（2）').click();
  assert.deepEqual(await calls(),[]);
  await button(library,'确认恢复').click();
  await button(library,'2 条导入失败').waitFor();
  assert.equal(await rows.count(),19);
  await button(library,'2 条导入失败').click();
  await library.getByLabel('全选录像').check();
  await button(library,'移除选中（2）').click();
  await button(library,'确认移除').click();
  await button(library,'已移除（10）').waitFor();
  assert.equal(await rows.count(),17);
  await button(rows.filter({hasText:'试播第0场.mp4'}),'移除').click();
  await button(library,'确认移除').click();
  await library.getByText('可剪辑 16 条',{exact:true}).waitFor();
  assert.equal(await rows.count(),16);
  await button(library,'已移除（11）').click();
  await button(rows.filter({hasText:'试播第0场.mp4'}),'恢复').click();
  await button(library,'确认恢复').click();
  await library.getByText('可剪辑 17 条',{exact:true}).waitFor();
  await button(library,'已移除（10）').click();
  const retryRow = rows.filter({hasText:'试播第17场.mp4'});
  assert.equal(await button(retryRow,'容错重试').count(),0);
  await button(retryRow,'恢复').click();
  await button(library,'确认恢复').click();
  await button(library,'已移除（9）').waitFor();
  await button(retryRow,'容错重试').click();
  assert.equal((await calls()).length,5);
  await button(library,'确认容错重试').click();
  await button(library,'已移除（9）').waitFor();
  await rows.filter({hasText:'试播第17场.mp4'}).getByText('等待导入').waitFor();
  assert.equal(await rows.count(),18);
  const target = i => ({task_id:'import-'+i,ordinal:0,revision:i+2});
  assert.deepEqual(await calls(),[
    {action:'library_restore',targets:[target(17),target(18)]},
    {action:'library_remove',targets:[target(17),target(18)]},
    {action:'library_remove',targets:[target(0)]},
    {action:'library_restore',targets:[target(0)]},
    {action:'library_restore',targets:[target(17)]},
    {action:'retry_minor',task_id:'import-17',revision:19},
  ]);
});

test('library rejects paths without a drop ticket and accepts a fresh drop after a native failure', async t => {
  const page = await dropWorkspace(t);
  await dropBatch(page);
  await checkDropCalls(page, []);
  await dropBatch(page, 'expired');
  const failure = page.getByText('拖入凭据已过期，请重新拖入。', {exact:false}).first();
  await failure.waitFor();
  await dropBatch(page, 'ticket2');
  await page.getByText('暂不支持这种素材格式', {exact:false}).first().waitFor();
  await failure.waitFor({state:'hidden'});
  await checkDropCalls(page, ['expired', 'ticket2']);
});

test('disabled local import cannot consume native drop tickets', async t => {
  const page = await dropWorkspace(t, {...readyCapability, features:{...readyCapability.features,
    local_import:{state:'unavailable'}}});
  assert.ok(await button(page, '导入本地素材').isDisabled());
  await dropBatch(page, 'disabled');
  await checkDropCalls(page, []);
});

test('one window completes monitoring to export with review, recovery and partial submission receipts', async t => {
  const page = await open(t);
  await button(page, '启用监控').click();
  await button(page, '停用监控').waitFor();
  await step(page, 'live');
  await button(page, '查看录制详情').click();
  await page.getByText('模拟断档', {exact: false}).waitFor();
  await button(page, '检查来源').click();
  await page.getByText('已开播 · 实际画质 1080p').waitFor();
  await button(page, '开始录制').click();
  await page.getByText('已找到同一场次的录制任务。').waitFor();
  await button(page, '结束录制').click();
  const dialog = page.getByRole('dialog', {name: '结束本场录制'});
  await dialog.waitFor();
  assert.equal(await page.evaluate(() => document.activeElement.textContent), '仅保存原片');
  assert.equal(await page.getByRole('button', {name: '暂停并执行流程'}).count(), 0);
  await dialog.getByRole('button', {name: '返回', exact: true}).click();

  await button(page, '切到其他工具').click();
  await page.evaluate(() => window.fixture.omitWake(true));
  await step(page, 'seal');
  await page.evaluate(() => window.fixture.prune());
  await button(page, '返回直播工具').click();
  await page.getByText('已完成 · 分片 2', {exact: false}).waitFor();
  await page.evaluate(() => window.fixture.omitWake(false));
  await button(page, '录像与项目').click();
  await button(page, '导入本地素材').click();
  await page.getByText('正在导入录像，检查完成后即可剪辑。', {exact: false}).waitFor();
  await page.getByLabel('离线封片', {exact: true}).check();
  await page.getByLabel('项目名称').fill('录制链路项目');
  await button(page, '保存为项目').click();
  await heading(page, '录制链路项目').waitFor();
  await page.evaluate(() => window.fixture.unlink());
  await button(page, '重新定位失联素材').click();
  await page.getByText('素材已重新定位。').waitFor();
  await button(page, '前往转写').first().click();
  await button(page, '开始转写').click();
  await page.getByText('转写已入队。').waitFor();
  await step(page, 'speech_window');
  await page.getByText('已完成 1 / 2 段', {exact: false}).waitFor();
  assert.equal(await page.getByLabel('转写进度').getAttribute('value'), '1');

  await button(page, '切换挂载').click();
  await step(page, 'transcribed');
  await button(page, '切换挂载').click();
  await page.getByText('商品字幕 1', {exact: true}).waitFor();
  await button(page, '前往规则与审片').click();
  await button(page, '生成候选').click();
  await page.getByText('规则任务已入队。').waitFor();
  await step(page, 'rules');
  await heading(page, '测试商品').waitFor();
  await page.getByText('商品字幕 0', {exact: false}).filter({visible: true}).waitFor();
  await button(page, '定位证据').click();
  await page.getByLabel('保留候选').check();
  await page.getByLabel('候选结束毫秒').fill('99999');
  await button(page, '保存审核草稿').click();
  await page.getByText('请核对每段的起止毫秒与媒体范围。').waitFor();
  await page.getByLabel('候选结束毫秒').fill('2200');
  await button(page, '保存审核草稿').click();
  await page.getByText('修订 1 · 计划 1 ·', {exact: false}).waitFor();

  await page.getByLabel('片段结束毫秒').fill('2100');
  await page.evaluate(() => window.fixture.bumpReview());
  await page.getByText('审核版本已变化', {exact: false}).waitFor();
  assert.equal(await button(page, '保存边界与计划').isDisabled(), true);
  await button(page, '放弃本地编辑').click();
  await page.getByLabel('片段结束毫秒').fill('2000');
  await button(page, '保存边界与计划').click();
  await page.getByText('修订 3 · 计划 2 ·', {exact: false}).waitFor();
  await page.getByLabel('撤销到修订').selectOption('1');
  await button(page, '撤销到该修订').click();
  await page.getByText('修订 4 · 计划 3 ·', {exact: false}).waitFor();
  await button(page, '批准计划').click();
  await page.getByText('审核轨迹', {exact: true}).click();
  await page.getByText('修订 5 · approve ·', {exact: false}).waitFor();
  await button(page, '前往导出').click();

  await button(page, '选择导出目录').click();
  await page.getByText('离线输出目录 1 · 审核', {exact: false}).waitFor();
  await button(page, '选择导出目录').click();
  await page.getByText('离线输出目录 2 · 审核', {exact: false}).waitFor();
  await page.evaluate(() => window.fixture.failDirectory('directory-2'));
  await button(page, '提交导出').click();
  await page.getByText('目标目录存在冲突。', {exact: false}).waitFor();
  await step(page, 'export');
  await button(page, '查看回执 export-1').click();
  await heading(page, '逐项回执').waitFor();
  for (const file of ['clip.mp4', 'clip.srt', 'manifest.json']) await page.getByText(file, {exact: false}).waitFor();
  await button(page, '打开导出目录').click();
  await button(page, '回看成片').click();
  await page.getByText('无法播放该文件，可重取预览。', {exact: false}).waitFor();

  await button(page, '设置').click();
  await page.getByText(fixtureMarker, {exact: false}).waitFor();
  await page.getByText('Whisper CPU · 可用').waitFor();
  await button(page, '选择旧工作区并预览').click();
  await page.getByLabel('rule · old-rule · imported').check();
  await button(page, '确认导入所选资料').click();
  await page.getByText('导入批次 batch-1', {exact: false}).waitFor();
  const calls = await methods(page);
  assert.ok(calls.includes('liveclip_project_work'));
  assert.ok(calls.includes('liveclip_review_details'));
  assert.ok(calls.includes('liveclip_tasks'));
  assert.ok(!calls.includes('launch_liveclip'));
  await noImplicitCancel(page);
});

test('opening the rules and review tab directly from a fresh workspace keeps the workspace mounted', async t => {
  const page = await open(t);
  const pageErrors = [];
  const consoleErrors = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => {if (message.type() === 'error') consoleErrors.push(message.text());});
  const crash = new Promise((_, reject) => page.on('pageerror', reject));
  crash.catch(() => {});
  await heading(page, '监控与录制').waitFor();
  const tabs = page.getByRole('navigation', {name: '直播工作台'});
  await tabs.getByRole('button', {name: '规则与审片', exact: true}).click();
  await Promise.race([heading(page, '规则与审片').waitFor(), crash]);
  assert.equal(await tabs.isVisible(), true);
  assert.equal(await heading(page, '直播录制与切片').isVisible(), true);
  await heading(page, '商品规则版本').waitFor();
  assert.equal(await page.getByLabel('规则版本').count(), 1);
  await heading(page, '候选与证据').waitFor();
  await page.getByText('先选择或完成一份转写。', {exact: false}).waitFor();
  assert.equal(await button(page, '生成候选').isDisabled(), true);
  assert.deepEqual(pageErrors, []);
  assert.deepEqual(consoleErrors, []);
});

test('stop controls omit absent dispatch and never send a synthetic pause-and-dispatch', async t => {
  const capability = {...readyCapability, features: {...readyCapability.features, recording_dispatch: null}};
  const page = await open(t, {capability});
  await button(page, '启用监控').click();
  await button(page, '停用监控').waitFor();
  await step(page, 'live');
  await button(page, '结束录制').click();
  const dialog = page.getByRole('dialog');
  await dialog.waitFor();
  assert.equal(await dialog.getByRole('button', {name: '保存并执行录后流程'}).count(), 0);
  await dialog.getByRole('button', {name: '返回'}).click();
  await button(page, '暂停').click();
  await page.getByText('已暂停 · 分片', {exact: false}).waitFor();
  await button(page, '查看录制详情').click();
  await button(page, '恢复录制').click();
  await page.getByText('录制恢复请求已提交。').waitFor();
  await button(page, '结束录制').click();
  await button(page, '仅保存原片').click();
  await page.getByText('已停止 · 分片', {exact: false}).waitFor();
  const stop = await page.evaluate(() => window.fixture.calls.filter(call => call[0] === 'liveclip_stop_recording_checked'));
  assert.deepEqual(stop.map(call => call[3]), ['pause', 'save_only']);
  await noImplicitCancel(page);
});

test('an available frozen route dispatches only after the explicit finish choice', async t => {
  const page = await open(t);
  await button(page, '启用监控').click();
  await button(page, '停用监控').waitFor();
  await step(page, 'live');
  await button(page, '结束录制').click();
  await button(page, '保存并执行录后流程').click();
  await page.getByText('已停止 · 分片', {exact: false}).waitFor();
  await button(page, '导出与任务').click();
  await page.getByText('转写字幕 ·', {exact: false}).waitFor();
  const stop = await page.evaluate(() => window.fixture.calls.filter(call => call[0] === 'liveclip_stop_recording_checked'));
  assert.deepEqual(stop.map(call => call[3]), ['save_and_dispatch']);
  await noImplicitCancel(page);
});

test('20,000 subtitles remain windowed and support search, timeline jumps and editing', async t => {
  const capability = {...readyCapability, features: {...readyCapability.features, preview_media: null}};
  const page = await open(t, {capability, long: true});
  await button(page, '录像与项目').click();
  await button(page, '前往转写').click();
  const list = page.getByRole('region', {name: '字幕列表'});
  const visibleSubtitleRows = () => list.locator('.lc-caption-row').count();
  await list.waitFor();
  const initialRows = await visibleSubtitleRows();
  assert.ok(initialRows > 0 && initialRows <= 100);
  t.diagnostic('20,000 cues: mounted rows in default viewport = ' + initialRows);
  await page.getByLabel('检索字幕').fill('中段唯一搜索词');
  await button(page, '跳到首个匹配').click();
  await page.getByText('06:15:00.000', {exact: true}).first().waitFor();
  assert.equal(await page.getByLabel('源时点').textContent(), '06:15:00.000');
  await page.getByLabel('检索字幕').fill('最后一个可搜商品');
  await button(page, '跳到首个匹配').click();
  await page.getByLabel('源时点').getByText('08:19:58.500').waitFor();
  await list.getByRole('button', {name: '查看或编辑 08:19:58.500'}).click();
  await page.getByLabel('字幕全文').fill('校订后的末段字幕');
  await button(page, '保存字幕修订').click();
  await page.getByText('字幕修订已保存。').waitFor();
  await page.getByLabel('跳转毫秒').fill('1200');
  await button(page, '跳转').click();
  assert.equal(await page.getByLabel('源时点').textContent(), '00:00:01.200');
  assert.ok(await visibleSubtitleRows() <= 100);
  await noImplicitCancel(page);
});

test('authorization submits the secret once and clears the input before the IPC returns', async t => {
  const page = await open(t, {authorization: true});
  const secret = 'https://fixture.invalid/live.m3u8?test=isolated-auth';
  const input = page.locator('input[name="source-url"]');
  await input.fill(secret);
  await button(page, '授予会话授权').click();
  await page.waitForFunction(() => window.authorizationCalls?.length === 1);
  assert.equal(await input.inputValue(), '');
  assert.equal(await button(page, '授予会话授权').isDisabled(), true);
  const [call] = await page.evaluate(() => window.authorizationCalls);
  assert.equal(call.method, 'liveclip_authorization');
  assert.equal(call.payload.url, secret);
  assert.equal(call.payload.room_id, 'fixture-room');
  assert.equal(call.payload.command.expected_revision, 0);
  await page.evaluate(() => window.finishAuthorization({
    ok: false,
    diagnostic: {code: 'liveclip_source_provider_unavailable'},
    error: window.authorizationCalls[0].payload.url,
  }));
  await page.getByRole('alert').getByText('当前无法验证授权直链。').waitFor();
  assert.equal(await input.inputValue(), '');
  assert.equal((await page.locator('form').innerText()).includes(secret), false);
  assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0);
});

test('native confirmation waits, reports a stale ticket and never retries the start', async t => {
  const page = await open(t, {confirmStale: true});
  await button(page, '检查来源').click();
  await page.getByText('已开播 · 实际画质 1080p').waitFor();
  await button(page, '开始录制').click();
  await page.getByText('正在确认录制场次，请等待服务器回执…').waitFor();
  assert.equal(await button(page, '开始录制').isDisabled(), true);
  await page.evaluate(() => window.finishRecordingConfirmation(Object.assign(new Error('票据过期'), {
    diagnostic: {code: 'source_observation_stale', retry_at_ms: 1800000000000},
  })));
  await page.getByText('场次确认已失效，请重新检查来源。').waitFor();
  await page.getByText('下次可重试时间', {exact: false}).waitFor();
  assert.equal(await page.evaluate(() => window.recordingConfirmationCalls), 1);
  await button(page, '检查来源').click();
  await page.getByText('已开播 · 实际画质 1080p').waitFor();
  assert.equal(await page.evaluate(() => window.recordingConfirmationCalls), 1);
});

test('recorder filters by room number and status, clears both and opens the guide', async t => {
  const page = await open(t);
  const search = page.getByLabel('搜索房间');
  const filter = page.getByLabel('录制状态');
  await search.fill('100');
  await heading(page, '离线主播').waitFor();
  await filter.selectOption('recording');
  await heading(page, '没有匹配的直播间').waitFor();
  await button(page, '清除筛选').click();
  assert.equal(await search.inputValue(), '');
  assert.equal(await filter.inputValue(), 'all');
  await heading(page, '离线主播').waitFor();
  await button(page, '录制工具').click();
  await button(page, '录制说明').click();
  await page.getByRole('dialog', {name:'录制说明'}).waitFor();
  await page.keyboard.press('Escape');
  await page.getByRole('dialog').waitFor({state:'hidden'});
  assert.ok(!(await methods(page)).includes('liveclip_mutate_room'));
});

test('creating a recording clears old filters and editing preserves room identity and quality', async t => {
  const page = await open(t);
  await page.getByLabel('搜索房间').fill('不存在的名称');
  await button(page, '新增录制').click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('主播或房间名').fill(' 测试直播间 ');
  await dialog.getByLabel('房间标识').fill(' 205 ');
  await dialog.getByLabel('优先画质').selectOption('720p');
  await dialog.getByLabel('录完后').selectOption('transcribe');
  await button(page, '保存房间').click();
  await heading(page, '测试直播间').waitFor();
  await button(page, '编辑房间').click();
  assert.equal(await dialog.getByLabel('房间标识').inputValue(), '205');
  assert.equal(await dialog.getByLabel('房间标识').isEditable(), false);
  assert.equal(await dialog.getByLabel('录制来源').isDisabled(), true);
  assert.equal(await dialog.getByLabel('优先画质').inputValue(), '720p');
  assert.equal(await dialog.getByLabel('录完后').inputValue(), 'transcribe');
  await button(page, '取消').click();
  assert.equal((await methods(page)).filter(name => name === 'liveclip_mutate_room').length, 1);
});

async function douyinWorkspace(t, quality = '高清') {
  const capability = {...readyCapability, features:{...readyCapability.features,
    authorization:{state:'available'}, douyin_recorder:{state:'available'}}};
  const page = await open(t, {ready:false, capability});
  await button(page, '接通宿主').waitFor();
  await page.evaluate(quality => {
    const fixture = window.fixture;
    const wire = fixture.wire.bind(fixture);
    let removed = false, loggedIn = false;
    const live = {room_id:'room-1', status:'paused', armed:false, anchor:'模拟昵称', duration:3723,
      file_size:1048576, library:{count:1, media_id:'test-media', project_id:'fixture-project'}};
    const legacy = {monitor_page:'https://www.douyin.com/user/fake-profile', platform:'douyin', interval:45};
    fixture.wire = async (method, ...args) => {
      const reply = await wire(method, ...args);
      if (method === 'liveclip_rooms') {
        reply.data = removed ? [] : reply.data.map(room => ({...room, authorization_state:'missing',
          settings:{...room.settings, display_name:window.dyNote ?? room.settings.display_name,
            provider:'direct-hls', media_settings:{legacy, quality}}}));
      }
      return reply;
    };
    window.dyCalls = [];
    window.dyLive = live;
    window.__TAURI_INTERNALS__ = {async invoke(method, {request}) {
      if (method !== 'liveclip_douyin') throw new Error('Unexpected command ' + method);
      if (request.action === 'list') return {rooms:removed ? [] : [{...live}], logged_in:loggedIn};
      window.dyCalls.push(request);
      if (request.action === 'start') Object.assign(live, {armed:true, status:'monitoring'});
      if (['stop','pause'].includes(request.action)) Object.assign(live, {armed:false, status:'paused'});
      if (request.action === 'remove') removed = true;
      if (request.action === 'login_open') return {session_id:'fake-login', status:'waiting'};
      if (request.action === 'login_finish') {loggedIn = true; return {status:'completed', logged_in:true};}
      if (request.action === 'add' && request.url === 'invalid') throw '无效的抖音地址';
      return {message:'操作已完成'};
    }};
  }, quality);
  await button(page, '接通宿主').click();
  await button(page, '启用监控').waitFor();
  return page;
}

async function refreshDouyin(page, patch) {
  await page.evaluate(value => Object.assign(window.dyLive,value), patch);
  await button(page,'录制工具').click();
  await button(page,'刷新列表').click();
}

async function wechatDialog(t, patch = {}) {
  const page = await douyinWorkspace(t);
  await page.evaluate(patch => {
    const bridge = window.__TAURI_INTERNALS__;
    const original = bridge.invoke;
    const status = window.wxStatus = {phase:'ready', bound:true, enabled:true, message:'微信已绑定。',
      alerts:{enabled:false, phase:'off', pending:0, last_sent_at:0, last_event:'', message:''}, ...patch};
    window.wxActions = [];
    bridge.invoke = async (method, payload) => {
      const request = payload.request;
      if (method !== 'liveclip_douyin' || !request.action.startsWith('wechat_')) return original(method, payload);
      if (request.action === 'wechat_status') return structuredClone(status);
      window.wxActions.push(request);
      if (request.action === 'wechat_alerts') {
        if (window.wxFail) throw new Error('DO_NOT_SHOW_RAW_ERROR');
        if (window.wxHold) await new Promise(resolve => {window.wxRelease = resolve;});
        Object.assign(status.alerts, {enabled:request.enabled, phase:request.enabled ? 'ready' : 'off'});
      } else if (request.action === 'wechat_disable' || request.action === 'wechat_enable') {
        status.enabled = request.action === 'wechat_enable';
        status.phase = status.enabled ? 'ready' : 'disabled';
        status.alerts.phase = status.enabled ? 'ready' : 'paused';
      } else throw new Error('Unexpected command');
      return structuredClone(status);
    };
  }, patch);
  const dialog = page.getByRole('dialog', {name:'微信遥控 · ClawBot'});
  const show = async () => {
    await page.locator('.lc-wx-entry').click();
    await dialog.getByText('微信已绑定。', {exact:true}).waitFor();
  };
  await show();
  return {page, dialog, show, toggle:dialog.getByRole('switch', {name:'微信异常提醒'})};
}

test('Douyin WeChat alert controls only appear for a bound account and supported host', async t => {
  const {page, dialog, show, toggle} = await wechatDialog(t, {phase:'disabled', bound:false, enabled:false});
  assert.equal(await toggle.count(), 0);
  await button(dialog, '微信扫码绑定').waitFor();
  await dialog.press('Escape');
  await page.evaluate(() => Object.assign(window.wxStatus, {bound:true, enabled:true, phase:'ready', alerts:null}));
  await show();
  assert.equal(await toggle.count(), 0);
  assert.deepEqual(await page.evaluate(() => window.wxActions), []);
});

test('Douyin WeChat alerts change only after acknowledgement and follow pause and resume', async t => {
  const {page, dialog, toggle} = await wechatDialog(t);
  assert.equal(await toggle.getAttribute('aria-checked'), 'false');
  await page.evaluate(() => {window.wxHold = true;});
  await toggle.click();
  await page.waitForFunction(() => window.wxRelease);
  assert.equal(await toggle.isDisabled(), true);
  assert.equal(await toggle.getAttribute('aria-checked'), 'false');
  await page.evaluate(() => {window.wxHold = false; window.wxRelease();});
  await dialog.getByText('已开启', {exact:true}).waitFor();
  assert.equal(await toggle.getAttribute('aria-checked'), 'true');
  await button(dialog, '暂停遥控').click();
  await dialog.getByText('已暂停', {exact:true}).waitFor();
  assert.equal(await toggle.isDisabled(), true);
  assert.equal(await toggle.getAttribute('aria-checked'), 'true');
  await button(dialog, '恢复遥控').click();
  await toggle.focus();
  await toggle.press('Space');
  await dialog.getByText('已关闭', {exact:true}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.wxActions), [
    {action:'wechat_alerts', enabled:true}, {action:'wechat_disable'},
    {action:'wechat_enable'}, {action:'wechat_alerts', enabled:false},
  ]);
  await dialog.locator('summary').click();
  for (const command of ['提醒状态', '开启提醒', '关闭提醒']) await dialog.getByText(command, {exact:true}).waitFor();
  await page.evaluate(() => {window.wxFail = true;});
  await toggle.click();
  await dialog.getByText(/未能确认提醒设置/).waitFor();
  assert.equal(await toggle.getAttribute('aria-checked'), 'false');
  assert.doesNotMatch(await dialog.innerText(), /DO_NOT_SHOW_RAW_ERROR/);
});

test('Douyin WeChat alerts explain activation, show pending and delivery results without clipping', async t => {
  const {page, dialog} = await wechatDialog(t, {phase:'needsMessage',
    alerts:{phase:'waiting', enabled:true, message:'请在微信给 ClawBot 发「菜单」。', pending:2,
      last_event:'测试直播间 · 画质下降', last_sent_at:1764451900, context_token:'DO_NOT_SHOW_TOKEN'}});
  const info = dialog.getByRole('status', {name:'提醒状态'});
  await info.getByText(/菜单/).waitFor();
  assert.match(await info.innerText(), /待确认 2 条/);
  assert.match(await info.innerText(), /测试直播间 · 画质下降/);
  assert.equal(await info.locator('time').getAttribute('datetime'), new Date(1764451900000).toISOString());
  assert.doesNotMatch(await dialog.innerText(), /DO_NOT_SHOW_TOKEN/);
  await page.setViewportSize({width:360, height:440});
  await dialog.locator('summary').click();
  await dialog.locator('footer').scrollIntoViewIfNeeded();
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollHeight > el.clientHeight));
  await page.evaluate(() => {
    window.wxStatus.phase = 'ready';
    Object.assign(window.wxStatus.alerts, {phase:'failed', message:'微信未确认送达，请发「菜单」重试。'});
  });
  await info.getByText('发送失败', {exact:true}).waitFor();
  assert.match(await info.innerText(), /微信未确认送达/);
  assert.deepEqual(await page.evaluate(() => window.wxActions), []);
});

test('Douyin displays the reported nickname, optional searchable note and local avatar only', async t => {
  const page = await douyinWorkspace(t);
  const room = page.locator('.lc-dy-room');
  const face = room.locator('.lc-face');
  const remote = [];
  page.on('request', r => { if (r.url().startsWith('https://example.invalid')) remote.push(r.url()); });
  await heading(page, '模拟昵称').waitFor();
  assert.equal(await room.locator('.lc-person p').textContent(), '备注 · 离线主播');
  assert.equal(await face.textContent(), '模');
  for (const query of ['离线主播', '模拟昵称', '']) {
    await page.getByLabel('搜索房间').fill(query);
    await heading(page, '模拟昵称').waitFor();
  }
  await button(page,'编辑 模拟昵称').click();
  assert.equal(await page.getByLabel('备注（选填）').inputValue(), '离线主播');
  await page.getByText(/不影响抖音昵称/).waitFor();
  await button(page,'取消').click();
  for (const type of ['png','jpeg','webp']) {
    const avatar = await page.evaluate(type => document.createElement('canvas').toDataURL('image/'+type), type);
    await refreshDouyin(page, {avatar});
    await page.waitForFunction(expected => {
      const img = document.querySelector('.lc-dy-room .lc-face img');
      return img?.src === expected && img.naturalWidth > 0;
    }, avatar);
  }
  await refreshDouyin(page, {anchor:'新昵称', avatar:'data:image/png;base64,AAAA'});
  await heading(page, '新昵称').waitFor();
  await face.getByText('新', {exact:true}).waitFor();
  await refreshDouyin(page, {anchor:'离线主播', avatar:'https://example.invalid/face.png'});
  await heading(page, '离线主播').waitFor();
  assert.equal(await face.locator('img').count(), 0);
  assert.doesNotMatch(await room.locator('.lc-person p').textContent(), /备注/);
  assert.deepEqual(remote, []);
  await page.evaluate(() => { window.dyNote = '直播间别名'; });
  await refreshDouyin(page, {anchor:'', avatar:null});
  await heading(page, '直播间别名').waitFor();
  assert.equal(await face.textContent(), '直');
  await page.evaluate(() => { window.dyNote = '抖音直播 · fake-profile'; });
  await refreshDouyin(page, {anchor:'真实主播'});
  await heading(page, '真实主播').waitFor();
  assert.doesNotMatch(await room.locator('.lc-person p').textContent(), /备注|抖音直播 ·/);
  await button(page,'编辑 真实主播').click();
  assert.equal(await page.getByLabel('备注（选填）').inputValue(), '');
});

test('Douyin highest quality keeps legacy room settings and reports only measured stream values', async t => {
  const page = await douyinWorkspace(t, '原画');
  const room = page.locator('.lc-dy-room');
  const stream = room.getByRole('group',{name:'直播实测画质'});
  const refresh = patch => refreshDouyin(page, patch);
  await room.getByText('锁定最高画质',{exact:true}).waitFor();
  assert.equal(await stream.count(),0);
  await button(page,'模拟昵称录制详情').click();
  await room.locator('.lc-dy-meta').getByText('锁定最高画质',{exact:true}).waitFor();
  await button(page,'编辑 模拟昵称').click();
  const select = page.getByLabel('视频画质');
  assert.equal(await select.inputValue(),'原画');
  assert.deepEqual(await select.locator('option').allTextContents(),['锁定最高画质','高清','标清']);
  await select.selectOption('标清');
  assert.equal(await page.locator('#lc-dy-quality-hint').count(),0);
  await select.selectOption({label:'锁定最高画质'});
  await page.getByText(/实际分辨率取决于直播源/).waitFor();
  assert.match(await page.locator('#lc-dy-quality-hint').innerText(), /分辨率相同.*30 帧优先于 22 帧/);
  await button(page,'保存修改').click();
  await select.waitFor({state:'hidden'});
  assert.equal(await page.evaluate(()=>window.dyCalls.find(c=>c.action==='edit').quality),'原画');
  await refresh({status:'recording',armed:true,stream:null});
  await stream.getByText('暂未测到分辨率').waitFor();
  assert.doesNotMatch(await stream.innerText(),/×|帧|kbps|1080|4K/);
  await refresh({stream:{width:720,height:1280,fps:29.97,bitrate_kbps:2500,limited:true,partial:true}});
  await stream.getByText('实测 720 × 1280').waitFor();
  assert.match(await stream.innerText(),/29\.97 帧\/秒[\s\S]*2500 kbps[\s\S]*低于 1080P[\s\S]*部分线路未测到画质/);
  await refresh({stream:{width:1080,height:1920,fps:null,bitrate_kbps:null,limited:false,partial:false}});
  await stream.getByText('实测 1080 × 1920').waitFor();
  assert.doesNotMatch(await stream.innerText(),/帧|kbps|低于|部分线路|4K/);
  await refresh({stream:{width:null,height:1920,fps:30,bitrate_kbps:null,limited:false,partial:true}});
  await stream.getByText('部分线路未测到画质').waitFor();
  assert.match(await stream.innerText(),/30 帧\/秒/);
  assert.doesNotMatch(await stream.innerText(),/1920|×|低于|kbps/);
  await refresh({status:'paused',armed:false});
  await stream.waitFor({state:'hidden'});
});

test('Douyin imports use monitor controls instead of HLS grants, stop safely and open the latest transcript', async t => {
  const page = await douyinWorkspace(t);
  assert.equal(await button(page,'管理来源授权').count(), 0);
  assert.equal(await button(page,'检查来源').count(), 0);
  await page.getByLabel('搜索房间').fill('fake-profile');
  await button(page, '启用监控').click();
  await button(page, '暂停监控').waitFor();
  assert.ok(await button(page, '编辑 模拟昵称').isDisabled());
  await button(page,'模拟昵称录制详情').click();
  await page.getByText('请先暂停监控，再编辑或移除').waitFor();
  assert.ok(await button(page, '移除 模拟昵称').isDisabled());
  await button(page,'模拟昵称录制详情').click();
  await button(page, '暂停监控').click();
  await button(page, '启用监控').waitFor();
  await page.evaluate(() => Object.assign(window.dyLive, {armed:true, status:'recording'}));
  await button(page,'录制工具').click();
  await button(page,'刷新列表').click();
  await page.getByLabel('录制状态').selectOption('recording');
  await page.getByText('01:02:03').waitFor();
  await button(page,'停止并保存').click();
  await button(page,'确认停止并保存').click();
  await button(page,'清除筛选').click();
  await button(page,'模拟昵称录制详情').click();
  await button(page,'前往转写').click();
  await heading(page, '转写与字幕').waitFor();
  const selection = await page.evaluate(() => JSON.parse(sessionStorage.getItem('aixkom.liveclip.workspace.v1')).selection);
  assert.equal(selection.mediaId, 'test-media');
  assert.equal(selection.projectId, 'fixture-project');
  await button(page,'监控与录制').click();
  await button(page,'模拟昵称录制详情').click();
  await button(page,'移除 模拟昵称').click();
  await button(page,'确认移除').click();
  await heading(page, '添加第一场直播').waitFor();
  assert.deepEqual(await page.evaluate(() => window.dyCalls),
    ['start','pause','stop','remove'].map(action => ({action, room_id:'room-1'})));
});

test('Douyin creation accepts share text, retains HLS as an option and saves login only on confirmation', async t => {
  const page = await douyinWorkspace(t);
  await button(page, '编辑 模拟昵称').click();
  assert.equal(await page.getByLabel('监控间隔（秒）').inputValue(), '45');
  assert.equal(await page.getByLabel('视频画质').inputValue(), '高清');
  assert.equal(await page.getByLabel('录制地址').isEditable(), false);
  await button(page, '取消').click();
  await button(page,'新增录制').click();
  assert.ok(await page.getByLabel('录制地址').isVisible());
  await button(page,'HLS 直播流').click();
  await page.getByLabel('房间标识').waitFor();
  await button(page,'抖音直播').click();
  await page.getByLabel('录制地址').fill('invalid');
  await button(page,'保存并监控').click();
  await page.getByText('无效的抖音地址').waitFor();
  const url = '复制链接 https://v.douyin.com/fake/ 打开抖音';
  await page.getByLabel('录制地址').fill(url);
  await page.getByLabel('录完后').selectOption('transcribe');
  await button(page,'保存并监控').click();
  await button(page,'抖音登录').click();
  await button(page,'打开登录窗口').click();
  await button(page,'我已登录，保存状态').click();
  await page.getByRole('button',{name:/登录已保存 · 待核验/}).waitFor();
  const calls = await page.evaluate(() => window.dyCalls.filter(item => item.action !== 'login_status'));
  assert.deepEqual(calls.slice(1), [
    {action:'add', url, interval:60, quality:'原画', name:'', start:true, transcribe:true},
    {action:'login_open'}, {action:'login_finish', session_id:'fake-login'},
  ]);
});

async function aiWorkspace(t, {fail = false} = {}) {
  const page = await open(t);
  await heading(page, '监控与录制').waitFor();
  await page.evaluate(async fail => {
    let config = {local: true, base_url: 'http://127.0.0.1:8093/v1', config_id: 'local-id',
      model: 'fixture-model', has_key: false, prompt: '默认提示', legacy_prompt: '原版偏好'};
    window.aiActions = [];
    window.__TAURI_INTERNALS__ = {async invoke(method, {request}) {
      if (method !== 'liveclip_ai') throw new Error('Unexpected command');
      window.aiActions.push([request.action, request.model, !!request.api_key]);
      if (request.action === 'preview') return {messages:[{system:'测试',data:'脱敏样本'}]};
      if (request.action === 'probe') return {...config, models: ['fixture-model']};
      if (request.action === 'save') config = {...config, local: false, config_id: 'remote-id',
        base_url: request.base_url, model: request.model, has_key: !!request.api_key, prompt: request.prompt};
      return {...config};
    }};
    const fixture = window.fixture;
    await fixture.wire('liveclip_start_recording');
    fixture.advance('seal');
    await fixture.wire('liveclip_submit', {request_id:'fixture-seed', kind:'transcribe'});
    fixture.advance('transcribed');
    const wire = fixture.wire.bind(fixture);
    fixture.wire = async (method, ...args) => {
      const reply = await wire(method, ...args);
      if (method === 'liveclip_task' && fail && reply.data?.kind === 'rules') {
        reply.data = {...reply.data, state:'failed', error:{message:'模型未返回有效的片段编号。'}};
      }
      if (method === 'liveclip_rules_report' && reply.data) {
        reply.data.candidates[0].reasons = ['AI 补选 · 展示了真实穿搭'];
      }
      return reply;
    };
  }, fail);
  await button(page,'录像与项目').click();
  await button(page,'前往转写').first().click();
  await button(page,'前往规则与审片').click();
  await page.getByText('本机 · fixture-model').waitFor();
  return page;
}

async function submittedRules(page) {
  return page.evaluate(() => window.fixture.calls
    .filter(([method, request]) => method === 'liveclip_submit' && request.kind === 'rules')
    .map(([, request]) => request.input));
}

test('AI local semantic selection binds the model without a key, and returns editable evidence', async t => {
  const page = await aiWorkspace(t);
  await button(page,'AI 语义补选').click();
  const prompt = page.getByLabel('本次选段提示词');
  assert.equal(await prompt.inputValue(), '默认提示');
  await button(page,'恢复原版偏好').click();
  assert.equal(await prompt.inputValue(), '原版偏好');
  await prompt.fill('  保留真实穿搭  ');
  await button(page,'生成候选').click();
  await page.getByText('AI 选段任务已入队。').waitFor();
  assert.deepEqual(await submittedRules(page), [{
    media_id: 'test-media', transcript_id: 'track-raw', transcript_revision: 0, rule_version_id: 'rules-v1',
    ai_mode: 'supplement', ai_instructions: '保留真实穿搭', ai_config_id: 'local-id', ai_remote_confirmed: false,
  }]);
  await step(page,'rules');
  await page.getByText('AI 补选 · 展示了真实穿搭').waitFor();
  await page.getByLabel('保留候选').check();
  await button(page,'本地规则').click();
  await button(page,'生成候选').click();
  await page.getByText('规则任务已入队。').waitFor();
  assert.deepEqual((await submittedRules(page))[1], {
    media_id:'test-media', transcript_id:'track-raw', transcript_revision:0, rule_version_id:'rules-v1',
  });
});

test('AI settings refresh across pages, remote highlight needs fresh consent and keys stay out of tasks', async t => {
  const page = await aiWorkspace(t);
  await button(page,'AI 高光选段').click();
  await button(page,'AI 设置').click();
  await page.getByLabel('接口地址').fill('https://fixture.invalid/v1');
  const key = page.getByLabel('API 密钥');
  const fakeKey = 'fake-key-for-offline-ui-only';
  await key.fill(fakeKey);
  await button(page,'获取模型').click();
  await page.getByText('已获取 1 个模型', {exact:false}).waitFor();
  await page.getByLabel('模型', {exact:true}).fill('remote-model');
  await button(page,'测试连接').click();
  await page.getByText('连接成功，模型已回复测试消息。').waitFor();
  await page.getByLabel('默认选段提示词').fill('寻找高光');
  await button(page,'保存设置').click();
  await page.getByText('AI 设置已保存。').waitFor();
  assert.equal(await key.inputValue(), '');
  await button(page,'前往选段').click();
  await page.getByText('远程 · remote-model').waitFor();
  assert.equal(await page.getByLabel('本次选段提示词').inputValue(), '寻找高光');
  const submit = button(page,'生成候选');
  const consent = page.getByRole('checkbox',{name:/允许本次任务发送.*fixture.invalid/});
  assert.ok(await submit.isDisabled());
  assert.ok(await consent.isDisabled());
  await button(page,'预览脱敏后将发送的内容').click();
  await page.getByText('共 1 组 · 仅本地预览').waitFor();
  await consent.check();
  await button(page,'规则 + AI 复核').click();
  assert.ok(await submit.isDisabled());
  await button(page,'AI 高光选段').click();
  assert.ok(await submit.isDisabled());
  assert.deepEqual(await submittedRules(page), []);
  assert.equal(await consent.isChecked(), false);
  await button(page,'预览脱敏后将发送的内容').click();
  await page.getByText('共 1 组 · 仅本地预览').waitFor();
  await consent.check();
  await submit.click();
  await page.getByText('AI 选段任务已入队。').waitFor();
  assert.ok(!await consent.isChecked());
  const [input] = await submittedRules(page);
  assert.equal(input.ai_mode, 'highlight');
  assert.equal(input.ai_config_id, 'remote-id');
  assert.equal(input.ai_remote_confirmed, true);
  assert.equal(input.ai_instructions, '寻找高光');
  const audit = await page.evaluate(() => ({
    calls: window.aiActions.filter(([action]) => action !== 'get'),
    shared: JSON.stringify([window.fixture.calls, localStorage, sessionStorage]),
  }));
  assert.deepEqual(audit.calls, [['probe','',true], ['probe','remote-model',true], ['save','remote-model',true],
    ['preview',undefined,false], ['preview',undefined,false]]);
  assert.ok(!audit.shared.includes(fakeKey));
});

test('AI review shows task errors and does not silently fall back to rules', async t => {
  const page = await aiWorkspace(t, {fail:true});
  await button(page,'规则 + AI 复核').click();
  await button(page,'生成候选').click();
  await page.getByRole('alert').filter({hasText:'模型未返回有效的片段编号。'}).waitFor();
  assert.deepEqual((await submittedRules(page)).map(row => row.ai_mode), ['review']);
  assert.ok(await button(page,'生成候选').isEnabled());
});
