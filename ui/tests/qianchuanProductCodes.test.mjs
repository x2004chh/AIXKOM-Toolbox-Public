import test from 'node:test';
import assert from 'node:assert/strict';
import {productCodeStyles} from '../src/useQianchuanProductCodes.js';
import {staleReply} from '../src/qianchuanReply.js';

test('a superseded refresh finishes without an error', () => {
  assert.equal(productCodeStyles('refresh_codes',{ok:false,stale:true}), staleReply);
});

test('real lookup failures and incomplete refreshes surface errors', () => {
  for(const action of ['codes','refresh_codes','correct_codes']){
    assert.throws(()=>productCodeStyles(action,{ok:false,error:'读取失败'}), /读取失败/);
  }
  assert.throws(()=>productCodeStyles('refresh_codes',{ok:true,data:{}}), /货号读取未完成/);
});
