import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import test from 'node:test';
import {createBridge, NOT_MIGRATED} from '../src/bridge/runtime.js';
import {restoreSuccess, shapes} from '../src/bridge/shapes.js';
import {SHUTDOWN_EVENT, TASK_EVENT, subscribeShutdown, subscribeTaskEvents} from '../src/bridge/events.js';

const manifest = JSON.parse(readFileSync(new URL('../../crates/contracts/methods.json', import.meta.url)));

test('Python uses the injected API and observes both ready timings', async () => {
  const host = new EventTarget();
  let observed = 0;
  const bridge = createBridge({host, isTauri: () => false, invoke: assert.fail});
  assert.equal(bridge.isReady(), false);
  await assert.rejects(bridge.call('bootstrap'), /尚未连接/);
  const dispose = bridge.onReady(() => observed++, assert.fail);
  const result = {ok: true, data: null};
  host.pywebview = {api: {choose_qianchuan_product_file: (...args) => {
    assert.deepEqual(args, []);
    return result;
  }}};
  host.dispatchEvent(new Event('pywebviewready'));
  dispose();
  host.dispatchEvent(new Event('pywebviewready'));
  assert.equal(observed, 1);
  assert.equal(bridge.isReady(), true);
  bridge.onReady(() => observed++, assert.fail)();
  assert.equal(observed, 2);
  assert.equal(await bridge.call('choose_qianchuan_product_file'), result);
});

test('Tauri probes readiness and sends positional arguments and request ID', async () => {
  let ready;
  const host = {pywebview: {api: {preview: assert.fail}}, crypto: {randomUUID: () => 'request-1'}};
  const bridge = createBridge({host, isTauri: () => true, invoke: async (name, args) => {
    if (name === 'ping') return 'pong';
    assert.equal(name, 'bridge_call');
    assert.deepEqual(args, {request: {method: 'preview', args: ['001', null], request_id: 'request-1'}});
    return {ok: true, data: {url: '/preview'}};
  }});
  assert.equal(bridge.isReady(), false);
  const observed = new Promise(resolve => {ready = resolve;});
  const dispose = bridge.onReady(ready, assert.fail);
  await observed;
  dispose();
  assert.deepEqual(await bridge.call('preview', '001', null), {url: '/preview'});
});

test('Python preserves legacy errors and adds code without transforming success', async () => {
  const diagnostic = {retryable: true};
  const host = {pywebview: {api: {
    query_uid: async () => ({error: '查询失败', diagnostic, code: 'invalid_input'}),
    progress: async () => ({ok: false}),
  }}};
  const {call} = createBridge({host, isTauri: () => false});
  await assert.rejects(call('query_uid'), error =>
    error instanceof Error && error.message === '查询失败' &&
    error.diagnostic === diagnostic && error.code === 'invalid_input');
  assert.deepEqual(await call('progress'), {ok: false});
});

test('Tauri method failure and command rejection surface error, diagnostic and code', async () => {
  const diagnostic = {owner_task: 'R4'};
  const reply = {ok: false, error: '未迁移', code: 'not_migrated', diagnostic};
  for (const invoke of [
    async () => reply,
    async () => {throw reply;},
  ]) {
    const {call} = createBridge({host: {}, isTauri: () => true, invoke, requestId: () => 'id'});
    await assert.rejects(call('add_files'), error =>
      error instanceof Error && error.message === NOT_MIGRATED &&
      error.code === reply.code && error.diagnostic === diagnostic);
  }
  const {command} = createBridge({host: {}, isTauri: () => true, invoke: async () => {
    throw {error: '游标无效', code: 'invalid_args'};
  }});
  await assert.rejects(command('bridge_snapshot'), {message: '游标无效', code: 'invalid_args'});
});

test('success mappings cover all 51 methods and preserve cancel, stale and string IDs', () => {
  assert.equal(manifest.length, 51);
  assert.deepEqual(Object.keys(shapes), manifest.map(({name}) => name));
  const data = {id: '8700000000000000001'};
  const ok = {ok: true, data};
  for (const [name, shape] of Object.entries(shapes)) {
    const expected = {
      direct: data, expanded: {ok: true, ...data}, wrapped: ok, ack: {ok: true},
    }[shape];
    assert.deepEqual(restoreSuccess(name, ok), expected, name);
  }
  assert.equal(restoreSuccess('choose_watermark', {ok: true, data: null}), null);
  assert.equal(restoreSuccess('choose_output', {ok: true, data: 'path'}), 'path');
  assert.equal(restoreSuccess('query_uid', {ok: true, data: {uid: data.id}}).uid, data.id);
  const cancelled = {ok: true, data: null};
  assert.deepEqual(restoreSuccess('choose_qianchuan_product_file', cancelled), cancelled);
  const stale = {...cancelled, stale: true, query_seq: 44};
  assert.deepEqual(restoreSuccess('read_qianchuan_product_view', stale), stale);
  assert.deepEqual(restoreSuccess('load_template', {ok: true, data: {cancelled: true}}), {cancelled: true});
});

const event = sequence => ({sequence, job_id: `job-${sequence % 2}`, kind: 'progress', payload: {}, ts: sequence});

test('events subscribe first, merge a snapshot with queued realtime events and deduplicate globally', async () => {
  let receive;
  let stopped = false;
  const applied = [];
  const subscription = subscribeTaskEvents({
    initialCursor: 2,
    listen: async (name, fn) => {
      assert.equal(name, TASK_EVENT);
      receive = fn;
      return () => {stopped = true;};
    },
    command: async (name, args) => {
      assert.equal(typeof receive, 'function');
      assert.equal(name, 'bridge_snapshot');
      assert.deepEqual(args, {cursor: 2});
      receive({payload: event(5)});
      receive({payload: event(4)});
      return {cursor: 4, events: [event(3), event(4)]};
    },
    apply: item => applied.push(item.sequence),
    onError: assert.fail,
  });
  await subscription.ready;
  receive({payload: event(4)});
  receive({payload: event(6)});
  assert.deepEqual(applied, [3, 4, 5, 6]);
  assert.equal(subscription.getCursor(), 6);
  subscription.close();
  receive({payload: event(7)});
  assert.deepEqual(applied, [3, 4, 5, 6]);
  assert.equal(stopped, true);
});

test('a realtime gap triggers a snapshot from the last applied cursor', async () => {
  let receive;
  const reads = [];
  const applied = [];
  const subscription = subscribeTaskEvents({
    listen: async (_, fn) => {receive = fn; return () => {};},
    command: async (_, {cursor}) => {
      reads.push(cursor);
      return reads.length === 1 ? {cursor: 1, events: [event(1)]} : {cursor: 3, events: [event(2), event(3)]};
    },
    apply: item => applied.push(item.sequence),
    onError: assert.fail,
  });
  await subscription.ready;
  receive({payload: event(4)});
  await new Promise(setImmediate);
  assert.deepEqual(reads, [0, 1]);
  assert.deepEqual(applied, [1, 2, 3, 4]);
  subscription.close();
});

test('an invalid cursor or incomplete snapshot stops the stream without applying partial data', async () => {
  for (const [command, code] of [
    [async () => {throw Object.assign(Error('过期'), {code: 'invalid_args'});}, 'invalid_args'],
    [async () => ({cursor: 5, events: [event(3), event(5)]}), 'event_stream_gap'],
  ]) {
    let error;
    let removed = false;
    const stream = subscribeTaskEvents({
      initialCursor: 2,
      listen: async () => () => {removed = true;},
      command,
      apply: assert.fail,
      onError: (value, cursor) => {error = value; assert.equal(cursor, 2);},
    });
    await stream.ready;
    assert.equal(error.code, code);
    assert.equal(removed, true);
  }
});

test('closing before listen registration completes releases the late listener', async () => {
  let finishListen;
  let disposed = false;
  const stream = subscribeTaskEvents({
    listen: () => new Promise(resolve => {finishListen = resolve;}),
    command: assert.fail,
    apply: assert.fail,
    onError: assert.fail,
  });
  stream.close();
  finishListen(() => {disposed = true;});
  await stream.ready;
  assert.equal(disposed, true);
});

test('shutdown maps confirmation IDs, sends both decisions, suppresses duplicate dialogs and reports timeout', async () => {
  let receive;
  let removed = false;
  let dialogs = 0;
  const commands = [];
  const statuses = [];
  const listener = subscribeShutdown({
    listen: async (name, callback) => {
      assert.equal(name, SHUTDOWN_EVENT);
      receive = callback;
      return () => {removed = true;};
    },
    command: async (name, args) => {
      commands.push({name, ...args});
      return {state: args.accepted ? 'stopping' : 'open'};
    },
    confirm: async ({active_tasks, confirmation_id}) => {
      assert.equal(active_tasks, 2);
      dialogs++;
      return confirmation_id === 3 ? 'monitor' : confirmation_id === 2;
    },
    onStatus: ({state}) => statuses.push(state),
    onError: assert.fail,
  });
  await listener.ready;
  for (const confirmation_id of [1, 1, 2, 3]) {
    await receive({payload: {state: 'confirm_required', confirmation_id, active_tasks: 2}});
  }
  await receive({payload: {state: 'timed_out', active_tasks: 2}});
  assert.equal(dialogs, 3);
  assert.deepEqual(commands, [
    {name: 'shutdown_confirm', confirmationId: 1, accepted: false, keepMonitor: false},
    {name: 'shutdown_confirm', confirmationId: 2, accepted: true, keepMonitor: false},
    {name: 'shutdown_confirm', confirmationId: 3, accepted: true, keepMonitor: true},
  ]);
  assert.deepEqual(statuses, ['open', 'stopping', 'stopping', 'timed_out']);
  listener.close();
  assert.equal(removed, true);
});
