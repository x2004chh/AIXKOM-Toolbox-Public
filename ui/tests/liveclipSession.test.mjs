
import assert from 'node:assert/strict';
import {test} from 'node:test';
import {builtinReady, createLiveclipClient} from '../src/modules/liveclip/client.js';
import {createFollower} from '../src/modules/liveclip/session.js';
import {makeFixture, readyCapability} from './liveclipFixture.mjs';

const cursor = (sequence, database_generation = 'db') => ({database_generation, sequence});
const snapshot = (sequence, generation) => ({cursor: cursor(sequence, generation), floor: 0, recordings: [], active_tasks: []});
const page = (sequences, next, high, generation) => ({
  status: 'page', events: sequences.map(sequence => ({sequence})), next_cursor: cursor(next, generation),
  high_watermark: high, floor: 0,
});

test('only the explicit supported builtin capability enables the workspace', () => {
  for (const capability of [null, {}, {state: 'available'}, {...readyCapability, state: 'unavailable'},
    {...readyCapability, state: 'deferred'}, {...readyCapability, ui_contract: '1'}, {...readyCapability, ui_contract: 2}]) {
    assert.equal(builtinReady(true, {liveclip: capability}), false);
  }
  assert.equal(builtinReady(false, {liveclip: readyCapability}), false);
  assert.equal(builtinReady(true, {liveclip: readyCapability}), true);
});

test('client sends method proposals with L1 arguments and retains service diagnostics', async () => {
  const command = {request_id: 'intent', expected_revision: 3};
  const client = createLiveclipClient({call: async (...args) => {
    assert.deepEqual(args, ['liveclip_stop_recording_checked', command, 'r1', 'save_only']);
    throw Object.assign(new Error('公开错误'), {code: 'invalid_args',
      diagnostic: {code: 'revision_conflict', retryable: true, retry_at_ms: 1000}});
  }});
  await assert.rejects(client.stopRecording(command, 'r1', 'save_only'), error => {
    assert.equal(error.message, '公开错误');
    assert.equal(error.code, 'revision_conflict');
    assert.equal(error.retryable, true);
    assert.equal(error.retryAtMs, 1000);
    return true;
  });
});

test('follower applies pages in order and does not advance to a newer snapshot high watermark', async () => {
  let first = true;
  let high = 5;
  const read = [];
  const changes = [];
  const client = {
    snapshot: async () => {
      if (first) {first = false; return snapshot(0);}
      return snapshot(++high);
    },
    events: async after => {
      read.push(after.sequence);
      if (after.sequence === 0) return page([1, 2], 2, 5);
      if (after.sequence === 2) return page([2, 3, 4], 4, 5);
      if (after.sequence === 4) return page([5], 5, 5);
      return page([6], 6, 6);
    },
  };
  const follower = createFollower(client, state => changes.push(state));
  await follower.refresh();
  assert.equal(changes.at(-1).snapshot.cursor.sequence, 6);
  assert.equal(changes.at(-1).cursor.sequence, 5);
  await follower.refresh();
  assert.deepEqual(read, [0, 2, 4, 5]);
  assert.equal(changes.at(-1).cursor.sequence, 6);
  follower.close();
});

for (const reason of ['expired', 'future', 'database_generation_mismatch']) {
  test('follower rebuilds fully after ' + reason, async () => {
    const changes = [];
    const read = [];
    let rebuilt = false;
    const follower = createFollower({
      snapshot: async () => rebuilt ? snapshot(8, 'new') : snapshot(0),
      events: async after => {
        read.push(after);
        if (!rebuilt) {
          rebuilt = true;
          return {status: 'rebuild', reason, high_watermark: 8, floor: 8, database_generation: 'new'};
        }
        return page([9], 9, 9, 'new');
      },
    }, state => changes.push(state));
    await follower.refresh();
    assert.deepEqual(read, [cursor(0), cursor(8, 'new')]);
    assert.equal(changes.at(-1).epoch, 2);
    assert.deepEqual(changes.at(-1).cursor, cursor(9, 'new'));
    follower.close();
  });
}

test('invalid order and read failure never commit an unprocessed cursor, and close ignores late replies', async () => {
  let finish;
  const seen = [];
  const read = [];
  let phase = 0;
  const follower = createFollower({
    snapshot: async () => snapshot(0),
    events: async after => {
      read.push(after.sequence);
      if (phase++ === 0) return page([2, 1], 2, 2);
      if (phase === 2) throw new Error('临时故障');
      return new Promise(resolve => {finish = resolve;});
    },
  }, state => seen.push(state));
  await follower.refresh();
  assert.deepEqual(read, [0, 0]);
  assert.equal(seen.at(-1).cursor.sequence, 0);
  assert.match(seen.at(-1).error.message, /临时故障/);
  const pending = follower.refresh();
  await Promise.resolve();
  assert.equal(typeof finish, 'function');
  follower.close();
  finish(page([1], 1, 1));
  await pending;
  assert.equal(seen.at(-1).cursor.sequence, 0);
});

test('fixture enforces idempotency and permits a cursor exactly on floor', async () => {
  const fixture = makeFixture();
  const command = {request_id: 'intent', expected_revision: 1};
  const input = {SetArmed: {room_id: 'room-1', armed: true}};
  const first = await fixture.wire('liveclip_mutate_room', command, input);
  assert.equal(first.ok, true);
  assert.deepEqual(await fixture.wire('liveclip_mutate_room', command, input), first);
  const conflict = await fixture.wire('liveclip_mutate_room', command, {Remove: {room_id: 'room-1'}});
  assert.equal(conflict.diagnostic.code, 'request_conflict');
  fixture.prune();
  const {data} = await fixture.wire('liveclip_snapshot');
  assert.deepEqual((await fixture.wire('liveclip_events', data.cursor, 100)).data.events, []);
  const expired = await fixture.wire('liveclip_events', {...data.cursor, sequence: 0}, 100);
  assert.equal(expired.data.reason, 'expired');
});
