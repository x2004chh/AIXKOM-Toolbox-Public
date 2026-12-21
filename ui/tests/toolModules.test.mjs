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
createRoot(document.querySelector('#root')).render(<Fixture/>);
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
    ['liveclip', 'qianchuan', 'color-grade', 'compressor', 'watermark', 'uid']);
  assert.deepEqual(await cards.locator('h3').allTextContents(), [
    '直播录制与切片', '商品卡计划工作台', '商品调色', '电商主图压缩', '批量图片水印', '达人 UID 查询',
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
