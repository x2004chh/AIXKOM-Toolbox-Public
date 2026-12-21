import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createBridge} from '../src/bridge/runtime.js';
import {builtinReady, capabilityMessage, createLiveclipClient} from '../src/modules/liveclip/client.js';

test('built-in activation requires the versioned capability', () => {
  const liveclip = {state: 'available', mode: 'builtin', ui_contract: 1};
  assert.equal(builtinReady(true, {liveclip}), true);
  assert.equal(builtinReady(false, {liveclip}), false);
  assert.equal(builtinReady(true, {liveclip: {...liveclip, ui_contract: 2}}), false);
  assert.equal(builtinReady(true, {liveclip: {...liveclip, mode: 'external'}}), false);
  assert.match(capabilityMessage({speech: {code: 'liveclip_resource_missing'}}, 'speech'),
    /liveclip_resource_missing/);
});

test('built-in client preserves null positions, cursor precision and public diagnostics', async () => {
  const calls = [];
  const page = {items: [{task_id: '9007199254740993', recovery_blocked: 'writer_unverified'}], next_after: null};
  const client = createLiveclipClient({call: async (method, ...args) => {
    calls.push([method, ...args]);
    if (method === 'liveclip_tasks') return page;
    if (method === 'liveclip_choose_export_directory') return null;
    throw Object.assign(new Error('版本冲突'), {diagnostic: {code: 'revision_conflict', retryable: false}});
  }});
  const filter = {state: null, kind: 'export', limit: 30};
  assert.deepEqual(await client.tasks(filter, null), page);
  assert.equal(await client.chooseExportDirectory(), null);
  const command = {request_id: 'intent-1', expected_revision: 5};
  await assert.rejects(client.retry(command, '9007199254740993'), {code: 'revision_conflict', retryable: false});
  assert.deepEqual(calls, [
    ['liveclip_tasks', filter, null],
    ['liveclip_choose_export_directory'],
    ['liveclip_retry_task', command, '9007199254740993'],
  ]);
});
test('R17 compatibility calls preserve status, acknowledgement and folder error semantics', async () => {
  const available = {available: true, videos_available: false, existing_workspace: false};
  const error = '录像文件夹尚未创建。请先打开录制与切片工作台。';
  const names = ['liveclip_status', 'launch_liveclip', 'open_liveclip_videos'];
  const legacy = createBridge({
    host: {pywebview: {api: {
      liveclip_status: async () => ({...available, workspace: '之前的直播工作区'}),
      launch_liveclip: async () => ({ok: true}),
      open_liveclip_videos: async () => ({error}),
    }}},
    isTauri: () => false,
  });
  const requests = [];
  const native = createBridge({
    host: {},
    isTauri: () => true,
    requestId: () => 'r17-test',
    invoke: async (_, {request}) => {
      requests.push([request.method, ...request.args]);
      switch (request.method) {
        case 'liveclip_status':
          return {ok: true, data: {...available, mode: 'builtin', workspace: '内置工作区', active_tasks: null}};
        case 'launch_liveclip':
          return {ok: true, data: null};
        case 'open_liveclip_videos':
          return {ok: false, code: 'invalid_args', error};
      }
    },
  });
  const read = async bridge => {
    const {workspace, ...status} = await bridge.call(names[0]);
    const launch = await bridge.call(names[1]);
    let folderError;
    try {await bridge.call(names[2]);} catch (failure) {folderError = failure.message;}
    return {workspace, status, launch, folderError};
  };
  const old = await read(legacy);
  const builtin = await read(native);
  assert.deepEqual(old.launch, builtin.launch);
  assert.equal(old.folderError, builtin.folderError);
  for (const key of Object.keys(available)) assert.equal(old.status[key], builtin.status[key]);
  assert.notEqual(old.workspace, builtin.workspace);
  assert.equal(builtin.status.mode, 'builtin');
  assert.equal(builtin.status.active_tasks, null);
  assert.deepEqual(requests, names.map(name => [name]));
});
test('local import progress keeps the ordered sealed media IDs', async () => {
  const progress = {task_id: 'task-1', total: 3, media_ids: ['media-9', 'media-2']};
  const client = createLiveclipClient({call: async (...args) => {
    assert.deepEqual(args, ['liveclip_local_import_progress', 'task-1']);
    return progress;
  }});
  assert.deepEqual(await client.localImportProgress('task-1'), progress);
});
test('source authorization states distinguish revocation and reauthorization', async () => {
  const {sourceStateLabel} = await import('../src/modules/liveclip/client.js');
  assert.equal(sourceStateLabel('revoked'), '授权已撤销');
  assert.equal(sourceStateLabel('reauthorization_required'), '需重新授权');
  assert.match(sourceStateLabel('source_observation_stale'), /重新检查来源/);
  assert.equal(sourceStateLabel('active'), '');
});