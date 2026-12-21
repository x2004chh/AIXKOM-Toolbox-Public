import test from 'node:test';
import assert from 'node:assert/strict';
import {importSelection,toggleImport,importLabel} from './upgradeImport.js';
test('document defaults honor conflicts, unavailable paths, and applied rows',()=>{
 const rows=[{id:'theme',selected:true,applicable:true},{id:'output',selected:false,applicable:true,reason:'路径不存在'},{id:'rule',conflict:true,applicable:true},{id:'unc',selected:true,applicable:false},{id:'done',selected:true,applicable:true,applied:true}];
 assert.deepEqual([...importSelection(rows)],['theme']);
 assert.deepEqual([...toggleImport(rows,new Set(),'rule')],['rule']);
});
test('selecting preset includes dependency and cancelling asset removes preset',()=>{
 const rows=[{id:'asset',table:'watermarks.json',key:'mark',applicable:true,conflict:true},{id:'preset',table:'watermark_presets.json',key:'preset',applicable:true,dependencies:['asset']}];
 const selected=toggleImport(rows,new Set(),'preset');assert.deepEqual([...selected],['asset','preset']);
 assert.deepEqual([...toggleImport(rows,selected,'asset')],[]);
});
test('unavailable dependency prevents preset selection and competing source is replaced',()=>{
 const rows=[{id:'bad',table:'watermarks.json',key:'mark',applicable:false},{id:'a',table:'watermarks.json',key:'mark',applicable:true},{id:'b',table:'watermarks.json',key:'mark',applicable:true},{id:'preset',table:'watermark_presets.json',key:'preset',applicable:true,dependencies:['bad']}];
 assert.deepEqual([...toggleImport(rows,new Set(),'preset')],[]);
 assert.deepEqual([...toggleImport(rows,new Set(['a']),'b')],['b']);
});
test('document labels identify settings, assets, presets, and custom dimensions',()=>{
 assert.match(importLabel({table:'preferences.json',key:'theme',payload:'dark'}),/主题/);
 assert.match(importLabel({table:'session.json',payload:'C:/out'}),/输出文件夹/);
 assert.match(importLabel({table:'watermarks.json',payload:{name:'Stamp'}}),/Stamp/);
 assert.match(importLabel({table:'watermark_presets.json',payload:{name:'Preset'}}),/Preset/);
 assert.match(importLabel({table:'platform_rules.json',key:'shop',payload:{width:800,height:900,max_kb:400}}),/800×900/);
});
