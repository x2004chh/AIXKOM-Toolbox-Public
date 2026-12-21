import test from 'node:test';
import assert from 'node:assert/strict';
import {watermarkGeometry,transformedConfig,watermarkHeightPercent,resizeWatermarkPercent} from '../src/watermarkGeometry.js';
const image={width:1000,height:500};
const config={width_percent:20,height_percent:null,position:'自由',x_percent:50,y_percent:50,angle:0};
const near=(a,b)=>assert.ok(Math.abs(a-b)<1e-6,`${a} != ${b}`);

test('corner scales both image-space dimensions while holding the opposite corner',()=>{
 const g=watermarkGeometry(config,image,2);
 const next=transformedConfig(config,g,'scale',100,50);
 near(next.width_percent,30);near(watermarkHeightPercent(next,image,2),30);
 assert.equal(next.height_percent,null);
 near(next.x_percent,55);near(next.y_percent,55);
 assert.equal(next.aspect_locked,true);
});
test('locked native width can change before the watermark source is ready and stays proportional on other products',()=>{
 const wider=resizeWatermarkPercent(config,'width',40,image,undefined);
 assert.equal(wider.height_percent,null);
 assert.equal(watermarkHeightPercent(wider,image,undefined),null);
 near(watermarkHeightPercent(wider,image,2),40);
 near(watermarkHeightPercent(wider,{width:500,height:1000},2),10);
 const taller=resizeWatermarkPercent(wider,'height',50,image,2);
 assert.equal(taller.height_percent,null);
 near(taller.width_percent,50);
 assert.equal(resizeWatermarkPercent(wider,'height',50,image,undefined),wider);
});
test('unlocked width waits for the actual logo aspect, then preserves visible height',()=>{
 const unlocked={...config,aspect_locked:false};
 assert.equal(resizeWatermarkPercent(unlocked,'width',60,image,undefined),unlocked);
 const resized=resizeWatermarkPercent(unlocked,'width',60,image,2);
 near(resized.width_percent,60);near(resized.height_percent,20);
});
test('width stretch follows a rotated local axis and preserves height',()=>{
 const c={...config,angle:45},g=watermarkGeometry(c,image,2);
 const next=transformedConfig(c,g,'width',Math.SQRT1_2*100,Math.SQRT1_2*100);
 near(next.width_percent,30);near(next.height_percent,20);
 assert.equal(next.aspect_locked,false);
});
test('height stretch preserves width',()=>{
 const g=watermarkGeometry(config,image,2);
 const next=transformedConfig(config,g,'height',0,100);
 near(next.width_percent,20);near(next.height_percent,40);
 near(next.y_percent,60);
});
test('free drag is clamped to the image, not to the letterbox',()=>{
 const g=watermarkGeometry(config,image,2);
 const next=transformedConfig(config,g,'move',-1000,1000);
 near(next.x_percent,10);near(next.y_percent,90);
});
test('named corner positioning retains legacy overflow placement',()=>{
 const g=watermarkGeometry({...config,width_percent:100,height_percent:100,position:'右下',margin:4,angle:45},image,2);
 near(g.cx,1000-20-(1500*Math.SQRT1_2)/2);
 near(g.cy,500-20-(1500*Math.SQRT1_2)/2);
 assert.ok(g.cy<0);
});
