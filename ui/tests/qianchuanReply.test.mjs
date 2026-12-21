import test from 'node:test';
import assert from 'node:assert/strict';
import {checkedReply, scanResult, staleReply} from '../src/qianchuanReply.js';

test('superseded scans finish silently while incomplete scans fail', () => {
  const stale = checkedReply({ok:true, data:null, stale:true});
  assert.equal(scanResult(stale), null);
  assert.throws(() => scanResult(checkedReply({ok:true, data:null}).data), /扫描结果不完整/);
});

test('superseded shop reads are ignored while real failures surface', () => {
  const fallback = '商品清单读取失败。';
  assert.equal(checkedReply({ok:false, stale:true}, fallback), staleReply);
  assert.throws(() => checkedReply({ok:false}, fallback), /商品清单读取失败/);
});
