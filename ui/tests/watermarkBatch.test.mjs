import test from 'node:test';
import assert from 'node:assert/strict';
import {visualWatermark,normalizeWatermarkBatch,watermarkExportConfig,selectionFromTemplate,rememberWatermark,materialConfig} from '../src/watermarkBatch.js';

const defaults={kind:'图片水印',width_percent:30,opacity:65,position:'右下',output_format:'无损 PNG（原尺寸）'};
const library=[{id:'a',name:'红色三角',image_path:'owned-a'},{id:'b',name:'蓝色矩形',image_path:'owned-b'}];
const a={...defaults,watermark_id:'a',width_percent:25,opacity:100,position:'左中'};
const b={...defaults,watermark_id:'b',width_percent:40,opacity:70,position:'右中'};
test('each export uses its saved settings, with live current settings taking precedence',()=>{
 const batch={enabled:true,ids:['a','b'],configs:{a:{...a,width_percent:5},b}};
 const result=watermarkExportConfig('watermark',a,batch,library,defaults);
 assert.deepEqual(result.watermark_ids,['a','b']);
 assert.deepEqual(result.watermark_configs.map(c=>[c.watermark_id,c.width_percent,c.opacity,c.position]),[['a',25,100,'左中'],['b',40,70,'右中']]);
 assert.equal(result.watermark_configs[0].watermark_name,'红色三角');
 assert.equal(result.watermark_configs[1].image_path,'owned-b');
});
test('unedited watermark starts from defaults, not from the current material',()=>{
 const result=watermarkExportConfig('watermark',a,{enabled:true,ids:['a','b']},library,defaults);
 assert.equal(result.watermark_configs[1].width_percent,30);
 assert.equal(result.watermark_configs[1].opacity,65);
});
test('switching away and back preserves per-material settings and selection',()=>{
 let batch=rememberWatermark({enabled:true,ids:['a','b']},a);
 assert.equal(materialConfig(library[1],batch,defaults).width_percent,30);
 batch=rememberWatermark(batch,b);
 assert.equal(materialConfig(library[0],batch,defaults).width_percent,25);
 assert.equal(materialConfig(library[1],batch,defaults).width_percent,40);
 assert.deepEqual(batch.ids,['a','b']);
});
test('resetting or applying a preset to one material does not modify another',()=>{
 let batch=rememberWatermark(rememberWatermark({enabled:true,ids:['a','b']},a),b);
 batch=rememberWatermark(batch,{...a,...defaults});
 assert.deepEqual(batch.configs.b,b);
 assert.equal(batch.configs.a.width_percent,30);
});
test('unselected current preview never joins the export set',()=>{
 const result=watermarkExportConfig('watermark',a,{enabled:true,ids:['b'],configs:{b}},library,defaults);
 assert.equal(result.watermark_id,'a');assert.deepEqual(result.watermark_configs.map(c=>c.watermark_id),['b']);
});
test('single watermark, text and compressor export omit batch fields',()=>{
 for(const [tool,kind,enabled] of [['watermark','图片水印',false],['watermark','文字水印',true],['compressor','图片水印',true]]){
  const result=watermarkExportConfig(tool,{...a,kind,watermark_ids:['stale'],watermark_configs:[b]},{enabled,ids:['b']},library,defaults);
  assert.ok(!('watermark_ids' in result));assert.ok(!('watermark_configs' in result));
 }
});
test('text changes cannot overwrite stored image watermark settings',()=>{
 const batch=rememberWatermark(rememberWatermark({enabled:true,ids:['a']},a),{...a,kind:'文字水印',width_percent:99});
 assert.equal(batch.configs.a.width_percent,25);
});
test('empty selection stays explicitly empty, never falls back to the preview',()=>{
 const result=watermarkExportConfig('watermark',a,{enabled:true,ids:[]},library,defaults);
 assert.deepEqual(result.watermark_ids,[]);assert.deepEqual(result.watermark_configs,[]);
});
test('new templates restore independent configs while presets discard batch fields',()=>{
 const template={...a,watermark_ids:['a','b'],watermark_configs:[a,b]};
 const batch=selectionFromTemplate(template,{enabled:false,ids:[]});
 assert.deepEqual(batch.ids,['a','b']);assert.deepEqual(batch.configs,{a,b});
 assert.deepEqual(visualWatermark(template),a);
});
test('old multi templates migrate shared settings; single templates keep saved configs',()=>{
 const batch=selectionFromTemplate({...a,watermark_ids:['a','b']},{enabled:false,ids:[]});
 assert.equal(batch.configs.b.width_percent,25);
 assert.equal(batch.configs.b.watermark_id,'b');
 const single=selectionFromTemplate(a,batch);
 assert.equal(single.enabled,false);assert.deepEqual(single.configs,batch.configs);
});
test('saved selections retain order and normalize malformed identifiers',()=>{
 assert.deepEqual(normalizeWatermarkBatch({enabled:true,ids:['b','','a','b',null]}),{enabled:true,ids:['b','a'],configs:{}});
});
