import assert from 'node:assert/strict';
import {after, before, test} from 'node:test';
import {createRequire} from 'node:module';
import {existsSync} from 'node:fs';
import {mkdtemp, rm} from 'node:fs/promises';
import {homedir, tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {createServer} from 'vite';

const require = createRequire(import.meta.url);
const ui = fileURLToPath(new URL('../', import.meta.url));
const entryUrl = '/src/__tool_modules_test.jsx';
const entryPath = path.join(ui, entryUrl.slice(1)).replaceAll('\\', '/');
const localPlaywright = path.join(homedir(), '.cache', 'codex-runtimes',
  'codex-primary-runtime', 'dependencies', 'node', 'node_modules', 'playwright-core');

const entry = `
import React from 'react';
import {createRoot} from 'react-dom/client';
import {ToolDirectory, ToolPages} from './ToolDirectory';
import {tools} from './toolRegistry';
import {createBridge} from './bridge/runtime';

const toolId = 'liveclip';
window.catalog = tools.map(({id, label, icon, Page, minimumMethods}) => ({
  id, label, icon: icon.displayName, lazy: Boolean(Page), minimumMethods,
}));
window.calls = [];
let available = true;
const status = () => available ? {
  available: true, workspace: 'fixture-workspace', videos_available: true, existing_workspace: false,
} : {available: false, message: '录制与切片组件缺失'};
const api = {
  async bootstrap() {
    const session = {tool: window.savedTool || 'home'};
    return window.useRust ? {
      session, module_capabilities: {liveclip: {state: 'deferred', reason_code: 'probe_on_entry'}},
    } : {session};
  },
  async liveclip_status() {window.calls.push('status'); return status();},
  async launch_liveclip() {
    window.calls.push('launch');
    await new Promise(resolve => {window.finishLaunch = resolve;});
    return {ok: true};
  },
  async open_liveclip_videos() {
    window.calls.push('open');
    return {error: '录像文件夹尚未创建', code: 'invalid_args'};
  },
};
window.pywebview = {api};
const bridge = createBridge({
  host: window, isTauri: () => Boolean(window.useRust), requestId: () => 'fixture',
  invoke: async (_, {request: {method, args}}) => {
    if (args.length) throw Error('Unexpected args');
    const result = await api[method]();
    if (result.error) return {ok: false, ...result};
    return {ok: true, data: method === 'launch_liveclip' ? null : result};
  },
});

function ActionFixture({useAction, ActionStatus}) {
  const {run, status} = useAction();
  window.trigger = kind => {
    run(async () => {
      if (kind === 'busy') await new Promise(resolve => {window.complete = resolve;});
      if (kind === 'error') throw new Error('临时错误');
      if (kind === 'retry') throw Object.assign(new Error('稍后重试'), {retryAtMs: Date.now() + 60000});
    }, '操作完成');
  };
  return <form onSubmit={e => {e.preventDefault(); window.submitted = true;}}>
    <ActionStatus status={status}/>
  </form>;
}

function Fixture() {
  const [activeId, setActive] = React.useState('home');
  const [bootstrap, setBootstrap] = React.useState(null);
  React.useEffect(() => {
    bridge.call('bootstrap').then(data => {setActive(data.session.tool); setBootstrap(data);});
  }, []);
  return <>
    <button onClick={() => setActive('home')}>首页</button>
    {activeId === 'home' && <ToolDirectory onOpen={setActive}/>}
    <ToolPages activeId={activeId} ready={Boolean(bootstrap)} call={bridge.call}
      moduleCapabilities={bootstrap?.module_capabilities}/>
    <span data-testid="bootstrap" data-ready={Boolean(bootstrap)}>{bootstrap?.module_capabilities?.[toolId]?.reason_code || ''}</span>
    <button onClick={() => {available = false; setActive('home');}}>模拟组件缺失</button>
  </>;
}
const root = createRoot(document.querySelector('#root'));
if (window.notificationsFixture) {
  Promise.all([import('./notificationStore.js'), import('./NotificationCenter.jsx')]).then(([store, {default: Center}]) => {
    store.startNotifications();
    window.notices = store;
    root.render(<div className="app"><Center/></div>);
  });
} else if (window.actionFixture) {
  Promise.all([import('./modules/liveclip/session.js'), import('./modules/liveclip/Workspace.jsx')])
    .then(([{useAction}, {ActionStatus}]) => root.render(<ActionFixture useAction={useAction} ActionStatus={ActionStatus}/>));
} else root.render(<Fixture/>);
`;

let browser, server, cache, baseUrl;
before(async () => {
  const playwright = [process.env.PLAYWRIGHT_MODULE, 'playwright', 'playwright-core', localPlaywright]
    .filter(Boolean).find(name => {
      try { return Boolean(require.resolve(name)); } catch { return false; }
    });
  assert.ok(playwright, 'The local frontend test prerequisites include Playwright');
  cache = await mkdtemp(path.join(tmpdir(), 'l10a-tool-modules-'));
  server = await createServer({
    root: ui, configFile: false, cacheDir: cache, logLevel: 'error',
    optimizeDeps: {
      noDiscovery: true,
      include: ['react', 'react-dom/client', 'lucide-react', '@astryxdesign/core/Button'],
    },
    server: {host: '127.0.0.1', port: 0},
    plugins: [{
      name: 'tool-modules-test', enforce: 'pre',
      resolveId(id) {if (id === entryPath || id === entryUrl) return entryPath;},
      load(id) {if (id === entryPath) return entry;},
      configureServer(vite) {
        vite.middlewares.use('/fixture', (_, response) => {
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
});

async function open(t, settings = {}) {
  const context = await browser.newContext({serviceWorkers: 'block'});
  t.after(() => context.close());
  await context.route('**/*', route => route.request().url().startsWith(baseUrl + '/') ?
    route.continue() : route.abort());
  await context.addInitScript(value => Object.assign(window, value), settings);
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  page.setDefaultTimeout(8000);
  await page.goto(baseUrl + '/fixture');
  return page;
}

test('Vite discovers the liveclip manifest and preserves directory order and search', async t => {
  const page = await open(t);
  await page.locator('[data-testid="bootstrap"][data-ready="true"]').waitFor({state: 'attached'});
  const cards = page.locator('.tool-card');
  await cards.first().waitFor();
  assert.deepEqual(await page.evaluate(() => window.catalog.map(tool => tool.id)),
    ['liveclip', 'douyin-publish', 'qianchuan', 'color-grade', 'compressor', 'watermark', 'uid']);
  assert.deepEqual(await cards.locator('h3').allTextContents(), [
    '直播录制与切片', '抖音发布', '商品卡计划工作台', '商品调色', '电商主图压缩', '批量图片水印', '达人 UID 查询',
  ]);
  assert.deepEqual(await page.evaluate(() => window.catalog[0]), {
    id: 'liveclip', label: '录制与切片', icon: 'Video', lazy: true,
    minimumMethods: ['liveclip_status', 'launch_liveclip', 'open_liveclip_videos'],
  });
  assert.equal(await page.locator('.standalone-tool').count(), 0);
  await page.getByRole('searchbox').fill('hotclip');
  assert.equal(await cards.count(), 1);
  await cards.first().click();
  await page.getByRole('button', {name: '打开录制与切片', exact: true}).waitFor();
  assert.deepEqual(await page.evaluate(() => window.calls), ['status']);
});

for (const useRust of [false, true]) {
  test((useRust ? 'Rust' : 'pywebview') + ' restores the liveclip route and keeps its mounted page', async t => {
    const page = await open(t, {useRust, savedTool: 'liveclip'});
    const launch = page.getByRole('button', {name: '打开录制与切片', exact: true});
    await launch.waitFor();
    assert.equal(await page.getByTestId('bootstrap').textContent(), useRust ? 'probe_on_entry' : '');
    const pageElement = page.locator('.standalone-tool');
    await pageElement.evaluate(element => {element.dataset.retained = '1';});
    await launch.click();
    const pending = page.getByRole('button', {name: '正在处理…', exact: true});
    assert.equal(await pending.isDisabled(), true);
    await page.getByRole('button', {name: '首页', exact: true}).click();
    assert.equal(await pageElement.isHidden(), true);
    await page.evaluate(() => window.finishLaunch());
    await page.locator('.tool-card').first().click();
    await page.getByText('已请求打开工作窗口。', {exact: false}).waitFor();
    assert.equal(await pageElement.getAttribute('data-retained'), '1');
    assert.equal(await page.evaluate(() => window.calls.filter(call => call === 'status').length), 3);
    await page.getByRole('button', {name: '打开录像文件夹', exact: true}).click();
    await page.getByRole('alert').getByText('录像文件夹尚未创建').waitFor();
    await page.getByRole('button', {name: '模拟组件缺失'}).click();
    await page.locator('.tool-card').first().click();
    await page.getByText('录制与切片组件缺失', {exact: true}).waitFor();
    assert.equal(await launch.count(), 0);
  });
}

test('action feedback expires per operation, keeps busy and retry, and closes without form submission', async t => {
  const page = await open(t, {actionFixture: true});
  await page.waitForFunction(() => !!window.trigger);
  await page.clock.install();
  const show = kind => page.evaluate(value => window.trigger(value), kind);
  const success = page.getByText('操作完成', {exact:true});
  await show('busy');
  await page.getByText('正在提交…').waitFor();
  await page.clock.fastForward(12000);
  assert.equal(await page.getByText('正在提交…').isVisible(), true);
  await page.evaluate(() => window.complete());
  await success.waitFor();
  await page.clock.fastForward(3000);
  await show('success');
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await page.clock.fastForward(1500);
  assert.equal(await success.isVisible(), true);
  await page.clock.fastForward(3000);
  await success.waitFor({state:'detached'});
  await show('error');
  const error = page.getByText('临时错误');
  await error.waitFor();
  await page.clock.fastForward(5000);
  assert.equal(await error.isVisible(), true);
  await page.clock.fastForward(3500);
  await error.waitFor({state:'detached'});
  await show('retry');
  const retry = page.getByRole('alert');
  await retry.waitFor();
  await page.clock.fastForward(10000);
  assert.equal(await retry.locator('time').count(), 1);
  await retry.locator('svg').click();
  await retry.waitFor({state:'detached'});
  await show('success');
  await success.click();
  await success.waitFor({state:'detached'});
  assert.equal(await page.evaluate(() => !!window.submitted), false);
});

test('notification center preserves read state on reload, filters, clears only confirmed records and masks secrets', async t=>{
  const page=await open(t,{notificationsFixture:true});
  const bell=page.locator('.nc-trigger');
  const feed=page.locator('.nc-feed article');
  const button=name=>page.getByRole('button',{name,exact:true});
  await bell.waitFor();
  await page.evaluate(()=>{
    localStorage.setItem('unrelated-task-history','preserved');
    window.notices.recordNotice('录制与切片',{busy:true});
    window.notices.recordNotice('录制与切片',{notice:'字幕完成'});
    window.notices.recordNotice('录制与切片',{notice:'字幕完成'});
    window.notices.recordNotice('抖音发布',{error:true,text:'异常 https://fixture.invalid/secret'});
    window.notices.recordNotice('商品调色',{message:'已保存',token:'raw-credential'});
    window.notices.recordNotice('千川乘方','Authorization: Bearer SECRET');
  });
  assert.doesNotMatch(await page.evaluate(()=>JSON.stringify(localStorage)),/raw-credential|fixture.invalid|SECRET/);
  await bell.click();
  await page.getByText('× 2').waitFor();
  assert.equal(await feed.count(),4);
  await page.locator('.nc-panel nav button').last().click();
  assert.equal(await feed.count(),1);
  await button('标为已读').click();
  await page.keyboard.press('Escape');
  await page.reload();
  await page.getByRole('button',{name:'通知中心，3 条未读'}).click();
  await page.locator('.nc-panel nav button').nth(1).click();
  assert.equal(await feed.count(),3);
  await button('全部已读').click();
  await page.getByText('没有未读通知').waitFor();
  await page.reload();
  await page.getByRole('button',{name:'通知中心，0 条未读'}).click();
  assert.equal(await feed.count(),4);
  await button('移除').first().click();
  await button('清空记录').click();
  await button('取消').click();
  assert.equal(await feed.count(),3);
  await button('清空记录').click();
  await page.evaluate(()=>window.notices.recordNotice('工具箱','新消息'));
  await button('确认清空').click();
  await page.getByText('新消息').waitFor();
  assert.equal(await feed.count(),1);
  await button('清空记录').click();
  await button('确认清空').click();
  await page.reload();
  await bell.click();
  await page.getByText('暂无通知').waitFor();
  assert.equal(await page.evaluate(()=>localStorage.getItem('unrelated-task-history')), 'preserved');
});

test('notification storage is bounded and keeps working in memory if storage is denied',async t=>{
  const page=await open(t,{notificationsFixture:true});
  await page.locator('.nc-trigger').waitFor();
  const status=await page.evaluate(()=>{
    Storage.prototype.setItem=()=>{throw Error('no storage');};
    for(let i=0;i<310;i++) window.notices.recordNotice('工具箱','示例'+i);
    const {items,volatile}=window.notices.noticeSnapshot();
    return [items.length,items[0].text,items.at(-1).text,volatile];
  });
  assert.deepEqual(status,[300,'示例309','示例10',true]);
  await page.locator('.nc-trigger').click();
  await page.getByRole('alert').filter({hasText:/本机存储不可用/}).waitFor();
});
