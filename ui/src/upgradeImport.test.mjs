import test from 'node:test';
import assert from 'node:assert/strict';
import {importSelection,toggleImport,importDecision} from './upgradeImport.js';
import {restoreSuccess} from './bridge/shapes.js';
test('all eight Rust-only methods unwrap their transport data',()=>{
  const data={phase:'pending'};
  for(const name of ['status','prepare','categories','list','apply','defer','decline','reopen'])assert.deepEqual(restoreSuccess('upgrade_import_'+name,{ok:true,data}),data);
});
const rows=[{id:'a',key:'one',table:'prefs',applicable:true,selected:true},{id:'b',key:'one',table:'prefs',applicable:true,conflict:true},{id:'c',key:'two',table:'prefs',applicable:false}];
test('conflicts are unchecked and only one source per key is selected',()=>{
  const selected=importSelection(rows);assert.deepEqual([...selected],['a']);
  assert.deepEqual([...toggleImport(rows,selected,'b')],['b']);
  assert.deepEqual([...toggleImport(rows,selected,'c')],['a']);
  assert.deepEqual([...toggleImport(rows,selected,'a')],[]);
});
test('later and decline buttons call only their persistence methods through a fake bridge',async()=>{
  const seen=[],call=async(...args)=>{seen.push(args);return {phase:'saved'};};
  await importDecision(call,'defer');await importDecision(call,'decline');
  assert.deepEqual(seen,[['upgrade_import_defer'],['upgrade_import_decline']]);
});
