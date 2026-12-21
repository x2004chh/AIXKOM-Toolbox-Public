// Run against native_host.py with a public test handle and its known numeric UID.
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {chromium} = require(process.env.PLAYWRIGHT_MODULE);

const qa = path.join(__dirname, '../build/native-qa');
const connection = JSON.parse(fs.readFileSync(path.join(qa, 'connection.json'), 'utf8'));
const handle = process.env.UID_TEST_HANDLE;
const expected = process.env.UID_TEST_EXPECTED;
assert.ok(handle && expected);
const errors = [];
const checks = [];
let browser, page;

async function verify() {
  for (let attempt = 0; attempt < 35; attempt++) {
    try { browser = await chromium.connectOverCDP('http://127.0.0.1:' + connection.port); break; }
    catch (err) { if (attempt === 34) throw err; await new Promise(r => setTimeout(r, 250)); }
  }
  page = browser.contexts()[0].pages()[0];
  page.on('pageerror', err => errors.push(err.message));
  await page.waitForFunction(() => window.__nativeDropReady === true);
  await page.getByRole('button', {name: '返回工作台'}).click();
  const search = page.getByRole('searchbox', {name: '搜索工具'});
  const toolCount = await page.locator('.tool-card').count();
  assert.ok(toolCount >= 3);
  await search.fill(' uId 查询器 ');
  assert.equal(await page.locator('.tool-card').count(), 1);
  await search.fill('达人');
  assert.equal(await page.locator('.tool-card').count(), 1);
  await search.fill('不存在的工具');
  await page.getByRole('button', {name: '显示全部'}).click();
  assert.equal(await page.locator('.tool-card').count(), toolCount);
  await page.screenshot({path: path.join(qa, 'v14-tools.png')});
  await page.getByRole('button', {name: /达人运营.*达人 UID 查询/}).click();
  const nav = name => page.getByRole('navigation').getByRole('button', {name, exact: true});
  const input = page.getByRole('textbox', {name: '抖音号或主页链接'});
  const submit = page.getByRole('button', {name: '查询 UID', exact: true});
  const number = page.getByRole('textbox', {name: '数字 UID', exact: true});
  const api = (name, ...args) => page.evaluate(([n, a]) => window.pywebview.api[n](...a), [name, args]);
  await input.waitFor();
  assert.ok(await submit.isDisabled());
  checks.push('registry home, search by category, empty search, card and direct navigation');

  // Record native calls that are irrelevant to a standalone tool. Capture only the clipboard
  // handoff here. native_uid_clipboard.py exercises the Windows STA and native text format.
  await page.evaluate(() => {
    window.uidQa = {imageCalls: [], copied: []};
    const api = window.pywebview.api;
    for (const name of ['preview', 'compression_estimate', 'import_paths', 'start_export']) {
      const original = api[name];
      api[name] = (...args) => { window.uidQa.imageCalls.push(name); return original(...args); };
    }
    api.copy_uid = async uid => { window.uidQa.copied.push(uid); return {ok: true}; };
  });
  const before = await api('bootstrap');
  await page.evaluate(file => window.dispatchEvent(new CustomEvent('aixkom-files-dropped', {detail: {paths:[file]}})), connection.file);
  await input.fill('https://www.douyin.com/video/1234');
  await input.press('Enter');
  await page.getByRole('alert').filter({hasText: '主页链接'}).waitFor();
  assert.equal((await api('bootstrap')).items.length, before.items.length);
  assert.deepEqual(await page.evaluate(() => window.uidQa.imageCalls), []);
  checks.push('invalid link explains the error; no image import, preview, estimate or export on query page');

  await input.fill(handle);
  await submit.click();
  await nav('批量水印').click();
  await page.getByRole('heading', {name: '素材列表', exact: false}).waitFor();
  await nav('主图压缩').click();
  await page.getByRole('button', {name: '开始批量处理'}).waitFor();
  await nav('UID 查询').click();
  await number.waitFor({timeout: 65000});
  assert.equal(await number.inputValue(), expected);
  await page.getByRole('button', {name: '复制 UID', exact: true}).click();
  await page.getByText('UID 已复制到剪贴板。').waitFor();
  assert.deepEqual(await page.evaluate(() => window.uidQa.copied), [expected]);
  assert.equal(await page.locator('.export-bar:visible').count(), 0);
  assert.deepEqual(await api('history'), before.history);
  checks.push('live handle, expected exact UID, in-flight navigation, both image editors, copy handoff, no query history');

  const missing = process.env.UID_NO_NUMBER_TEST_HANDLE;
  if (missing) {
    await input.fill(missing);
    assert.equal(await number.count(), 0);
    await input.press('Enter');
    await page.getByText('已找到账号，公开资料未返回数字 UID。').waitFor({timeout: 65000});
    assert.equal(await page.getByRole('button', {name: '复制 UID', exact: true}).count(), 0);
    checks.push('live profile with no numeric UID, stale result and copy removed');
  }

  await input.fill(''); // independent of the account names used for live tests
  await page.screenshot({path: path.join(qa, 'v14-uid.png')});
  await page.waitForFunction(async () => (await window.pywebview.api.bootstrap()).session.tool === 'uid');
  const session = (await api('bootstrap')).session;
  for (const value of [handle, expected]) assert.ok(!JSON.stringify(session).includes(value));
  await page.reload();
  await input.waitFor();
  assert.equal(await input.inputValue(), '');
  assert.ok(await submit.isDisabled());
  assert.deepEqual(errors, []);
  checks.push('restore route without storing query text or numeric UID; no script errors');
}

(async () => {
  let failure;
  try { await verify(); } catch (err) { failure = err; }
  finally {
    if (page) await page.evaluate(() => window.pywebview.api.finish_test()).catch(() => {});
    if (browser) await browser.close().catch(() => {});
    fs.writeFileSync(path.join(qa, 'v14-uid-report.json'), JSON.stringify({ok: !failure, checks, errors, error: failure?.message}, null, 2));
  }
  if (failure) throw failure;
  console.log(checks.join('\n'));
})().catch(err => { console.error(err); process.exitCode = 1; });
