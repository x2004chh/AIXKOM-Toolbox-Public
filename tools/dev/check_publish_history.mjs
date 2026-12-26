// Exercise the exact history reader offline. Neither Ego nor a real login is required.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'

const src = readFileSync(new URL('../../src-tauri/src/douyin_publish/history.inc', import.meta.url), 'utf8')
const AsyncFunction = (async () => {}).constructor
const run = new AsyncFunction('page', 'expected', 'identity', 'reply', src)
const handle = '100000009'
const numeric = { unique_id: '', short_id: handle }
const work = '1234567890123456789'
async function read(author, expected = handle, changes = {}, review = 2, actual = expected) {
  const post = { aweme_id: work, desc: '上身看版型', author, status_value: 102,
    create_time: 1234567890, status: { private_status: 0 }, ...changes }
  const lists = [
    { items: [{ id: work, review: { status: review } }], aweme_list: [post] },
    { aweme_list: [{ ...post, anchor_info: {
      extra: JSON.stringify([{ product_id: '123456', shop_id: '123457', elastic_title: '短外套' }]) } }] }
  ]
  const urls = ['https://creator.douyin.com/janus/douyin/creator/pc/work_list',
    'https://www.douyin.com/aweme/v1/web/aweme/post/']
  let index = -1, pending = false
  const page = {
    async goto() { index++; pending = true },
    async waitForSelector() {},
    async evaluate(fn, arg) { return arg === expected ? true : '' },
    async events() {
      if (!pending) return []
      pending = false
      return [{ method: 'Network.responseReceived', params: { response: { url: urls[index] }, requestId: index } }]
    },
    async cdp(method, args) {
      if (method === 'Network.getResponseBody')
        return { body: JSON.stringify({ status_code: 0, ...lists[args.requestId] }) }
    }
  }
  const replies = []
  await run(page, expected, { ok: actual === expected, handle: actual }, v => replies.push(v))
  assert.equal(replies.length, 1)
  return replies[0]
}

const result = await read(numeric)
assert.equal(result.rows.length, 1)
assert.equal(result.rows[0].product, '123456')
assert.equal(result.rows[0].cart, '短外套')
assert.ok((await read({ short_id: Number(handle) })).ok)
assert.ok((await read({ unique_id: 'shop_name', short_id: handle }, 'shop_name')).ok)
assert.ok((await read({ unique_id: handle, short_id: '234567' })).ok)
for (const author of [{ unique_id: 'other', short_id: handle }, { short_id: '0' + handle },
  { uid: handle }, {}, null, { short_id: Number.MAX_SAFE_INTEGER + 1 }]) {
  const failure = await read(author)
  assert.equal(failure.ok, false)
  assert.match(failure.status, /作者/)
}
assert.equal((await read({ short_id: 'shop_name' }, 'shop_name')).ok, false)
assert.equal((await read(numeric, handle, {}, 2, 'other')).ok, false)
for (const changes of [{ status: { private_status: 1 } }, { timer: { public_time: 9999999999 } },
  { status_value: 0 }, { desc: '' }, { is_live_replay: true }]) {
  assert.match((await read(numeric, handle, changes)).status, /正常公开视频/)
}
assert.equal((await read(numeric, handle, {}, 1)).ok, false)
console.log('PASS numeric and custom handles, mismatches, privacy, review, schedule, shopping link')
