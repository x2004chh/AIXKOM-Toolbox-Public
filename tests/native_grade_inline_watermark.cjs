// Drives the same WebView and application bridge used by the packaged Windows application.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {connect, api, nav, grade, rows, slider, getPage, close} = require('./native_grade.cjs');
const config = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const [red, blue] = config.watermarks;
const report = {ok:false, ui_ok:false, views:{}, checks:[], pageErrors:[]};
let page;
const panel = () => grade().getByTestId('grade-watermark-settings');
const canvas = () => grade().getByTestId('grade-watermark-preview');
const button = name => grade().getByRole('button',{name,exact:true});
const control = (role,name) => panel().getByRole(role,{name,exact:true});
const markButton = mark => control('button', '使用水印 '+mark.name);
const multi = () => control('checkbox','多水印分别导出');
const choose = mark => control('checkbox','导出水印 '+mark.name);
const input = name => control('spinbutton',name);

async function stillGrading() {
  assert.equal(await nav('商品调色').getAttribute('aria-current'), 'page');
  assert.ok(await grade().isVisible());
}

async function openPanel() {
  if (!await panel().isVisible()) await button('设置批量水印').click();
  await panel().waitFor();
  await stillGrading();
}

async function settings(mark, width, height, anchor, opacity) {
  await markButton(mark).click();
  await control('checkbox','锁定宽高比例').uncheck();
  await input('水印宽度占比').fill(String(width));
  await input('水印高度占比').fill(String(height));
  await control('button',anchor).click();
  await control('button','保持原色').click();
  await input('水印不透明度').fill(String(opacity));
  await canvas().getByRole('button',{name:'拖动水印位置'}).waitFor();
}

async function saved(mark, width, height, opacity) {
  await markButton(mark).click();
  assert.equal(Number(await input('水印宽度占比').inputValue()),width);
  assert.equal(Number(await input('水印高度占比').inputValue()),height);
  assert.equal(Number(await input('水印不透明度').inputValue()),opacity);
}

async function capture(mark, opacity) {
  const frame = canvas();
  await frame.waitFor();
  await page.waitForFunction(name=>{
    const panel = document.querySelector('[data-testid=grade-watermark-settings]');
    const stage = document.querySelector('[data-testid=grade-watermark-preview]');
    const image = stage?.querySelector('.watermark-source');
    if (!image?.complete || !image.naturalWidth ||
        panel?.querySelector('[aria-pressed=true].library-select')?.getAttribute('aria-label')!=='使用水印 '+name) return false;
    const ctx=document.createElement('canvas').getContext('2d');
    ctx.drawImage(image,0,0,1,1);
    const [r,,b]=ctx.getImageData(0,0,1,1).data;
    return name==='红标' ? r>b+100 : b>r+100;
  },mark.name);
  const bounds = await frame.evaluate(el=>{
    const f=el.getBoundingClientRect(),m=el.querySelector('.watermark-transform').getBoundingClientRect();
    return [(m.left-f.left)/f.width,(m.top-f.top)/f.height,(m.right-f.left)/f.width,(m.bottom-f.top)/f.height];
  });
  const screenshot='inline-'+mark.name+'.png';
  await frame.screenshot({path:path.join(config.qa,screenshot)});
  return {bounds,screenshot,opacity};
}

async function exportChecked(count) {
  await button('按当前水印导出').click();
  const deadline=Date.now()+100000;
  while(Date.now()<deadline){
    const job=await api('progress');
    if(!job.running && job.failures?.length) throw Error(JSON.stringify(job.failures));
    if(!job.running && job.success===count && job.results.length===count) {
      await stillGrading();
      return job.results;
    }
    if(await grade().locator('.grade-error').isVisible()) throw Error(await grade().locator('.grade-error').innerText());
    await new Promise(resolve=>setTimeout(resolve,180));
  }
  throw Error('Timed out waiting for '+count+' watermark outputs');
}

async function main() {
  await connect();
  page=getPage();
  page.on('pageerror',err=>report.pageErrors.push(err.message));
  page.setDefaultTimeout(20000);
  await nav('商品调色').click();
  await page.evaluate(folders=>window.dispatchEvent(new CustomEvent('aixkom-files-dropped',{detail:{paths:folders}})),config.folders);
  await rows().nth(1).waitFor();
  await rows().filter({hasText:path.basename(config.folders[0])}).locator('.asset-open').click();
  await slider().focus();
  const {current,step}=await slider().evaluate(el=>({current:Number(el.value),step:Number(el.step)}));
  for (let i=0;i<Math.round((1-current)/step);i++) await slider().press('ArrowRight');
  assert.ok(Math.abs(Number(await slider().inputValue())-1)<.001);
  await button('同步到勾选图片').click();
  await page.waitForFunction(()=>document.querySelector('img.grade-preview-image')?.dataset.quality==='final');
  await page.evaluate(()=>{
    window.gradeWatermarkQaCounts={};
    for(const key of ['grade_stage','grade_preview','watermark_preview_source']) {
      const original=window.pywebview.api[key];
      window.gradeWatermarkQaCounts[key]=0;
      window.pywebview.api[key]=(...args)=>{window.gradeWatermarkQaCounts[key]++;return original(...args)};
    }
  });
  await openPanel();
  const initial=await api('bootstrap');
  assert.equal(initial.items.filter(i=>i.grade_copy).length,0,'Opening the settings rendered full-size copies');
  assert.equal(await multi().isChecked(),false);

  await settings(red,25,12,'左上',100);
  const drag=canvas().getByRole('button',{name:'拖动水印位置',exact:true});
  const base=await canvas().boundingBox();
  const handle=await drag.boundingBox();
  const x=handle.x+handle.width/2,y=handle.y+handle.height/2;
  await page.mouse.move(x,y);
  await page.mouse.down();
  await page.mouse.move(x+base.width*.12,y+base.height*.14,{steps:8});
  await page.mouse.up();
  report.views[red.name]=await capture(red,100);
  const redBounds=report.views[red.name].bounds;
  assert.ok(redBounds[0]>.13 && redBounds[0]<.19 && redBounds[1]>.14 && redBounds[1]<.20,JSON.stringify(redBounds));
  report.editingCalls=await page.evaluate(()=>window.gradeWatermarkQaCounts);
  assert.equal(report.editingCalls.grade_stage,0);
  assert.equal(report.editingCalls.grade_preview,0);
  report.single=await exportChecked(2);
  assert.ok(report.single.every(r=>r.watermark_id===red.id));
  await multi().check();
  await choose(blue).check();
  await settings(blue,40,24,'右下',70);
  report.views[blue.name]=await capture(blue,70);
  const blueBounds=report.views[blue.name].bounds;
  assert.ok(blueBounds[0]>.50 && blueBounds[1]>.68 && blueBounds[2]>.9 && blueBounds[3]>.9);
  await saved(red,25,12,100);
  const restored=await capture(red,100);
  restored.bounds.forEach((v,i)=>assert.ok(Math.abs(v-redBounds[i])<.002));
  await choose(red).uncheck();
  await choose(blue).uncheck();
  assert.ok(await button('按当前水印导出').isDisabled(),'Empty watermark selection can still export');
  await choose(red).check();
  await choose(blue).check();
  await button('返回调色').click();
  await stillGrading();
  assert.ok(!await panel().isVisible());
  await openPanel();
  await saved(blue,40,24,70);
  for (const mark of config.watermarks) assert.ok(await choose(mark).isChecked());
  await markButton(red).click();
  await panel().evaluate(el=>{
    const library = el.querySelector('.watermark-batch-controls').getBoundingClientRect();
    el.scrollTop += library.top-el.getBoundingClientRect().top-82;
  });
  await page.locator('.toast').waitFor({state:'hidden',timeout:5000});
  await page.screenshot({path:path.join(config.qa,'商品调色-内置水印设置.png')});
  report.multi=await exportChecked(4);
  report.exportedCalls=await page.evaluate(()=>window.gradeWatermarkQaCounts);
  assert.equal(new Set([...report.single,...report.multi].map(r=>r.path)).size,6,'A repeated export overwrote existing files');
  for (const output of config.folders) for (const mark of config.watermarks) {
    assert.ok(report.multi.some(r=>r.watermark_id===mark.id && r.path.includes(path.sep+path.basename(output)+path.sep)));
  }
  await nav('工作台').click();
  await nav('商品调色').click();
  await openPanel();
  await saved(red,25,12,100);
  const deadline=Date.now()+10000;
  while(true) {
    const state=(await api('bootstrap')).session.watermark_batch;
    if(state?.enabled && state.ids?.length===2 && state.configs?.[red.id]?.position==='自由' &&
        state.configs?.[blue.id]?.opacity===70) break;
    assert.ok(Date.now()<deadline,'Watermark session was not saved');
    await new Promise(resolve=>setTimeout(resolve,150));
  }
  await page.reload();
  await nav('商品调色').click();
  await openPanel();
  assert.ok(await multi().isChecked());
  for (const mark of config.watermarks) assert.ok(await choose(mark).isChecked());
  await saved(blue,40,24,70);
  await saved(red,25,12,100);
  // Exercise the third layout independently, on only one of the two source folders.
  await rows().filter({hasText:path.basename(config.folders[0])}).locator('.asset-open').click();
  await rows().filter({hasText:path.basename(config.folders[1])}).locator('input[type=checkbox]').uncheck();
  await multi().uncheck();
  await markButton(blue).click();
  await control('checkbox','平铺水印').check();
  await panel().locator('summary').filter({hasText:'更多水印设置'}).click();
  const angle=control('slider','旋转角度');
  await angle.focus();
  for(let i=0;i<30;i++) await angle.press('ArrowRight');
  const degrees=await angle.evaluate(el=>Number(el.getAttribute('aria-valuenow')??el.value));
  assert.equal(degrees,30);
  await canvas().getByRole('img',{name:'平铺水印预览'}).waitFor();
  const tileCapture='inline-rotation-tiled.png';
  await canvas().screenshot({path:path.join(config.qa,tileCapture)});
  const tiled=await exportChecked(1);
  assert.equal(tiled[0].watermark_id,blue.id);
  assert.ok(tiled[0].path.includes(path.sep+path.basename(config.folders[0])+path.sep));
  report.tile={degrees,screenshot:tileCapture,path:tiled[0].path};
  // Changing type must keep both the last image brand and the edited text.
  for(const mark of [red,blue]) {
    await markButton(mark).click();
    await control('button','文字水印').click();
    const textField=control('textbox','水印文字');
    if(mark===red) await textField.fill('春季门店');
    else assert.equal(await textField.inputValue(),'春季门店');
    await control('button','图片水印').click();
    assert.equal(await markButton(mark).getAttribute('aria-pressed'),'true');
  }
  // The untouched built-in watermark still has its auto height. A width-only edit
  // with the lock on must not bake the current photo ratio into future exports.
  await control('button','使用水印 AIXKOM').click();
  assert.ok(await control('checkbox','锁定宽高比例').isChecked());
  await input('水印宽度占比').fill('37');
  await rows().filter({hasText:path.basename(config.folders[1])}).locator('.asset-open').click();
  await page.waitForFunction(()=>document.querySelector('.grade-caption')?.textContent.includes('660'));
  await canvas().getByRole('img',{name:'可拖动水印'}).waitFor();
  const savedDeadline=Date.now()+10000;
  while(true) {
    const current=(await api('bootstrap')).session.watermark;
    if(current?.watermark_id==='builtin' && current.width_percent===37) {
      assert.equal(current.height_percent,null);
      report.lockedWidthOnSecondImage=current.width_percent;
      break;
    }
    assert.ok(Date.now()<savedDeadline,'Width-only edit was not saved');
    await new Promise(resolve=>setTimeout(resolve,120));
  }
  assert.deepEqual(report.pageErrors,[]);
  report.checks.push('在商品调色中直接设置、拖动、按勾选图片导出','关闭再打开、切换工具、重新加载后保留两套配置与勾选');
  report.ui_ok=true;
}

main().catch(async err=>{
  report.error=err.stack;
  if(page){
    report.visible=await page.locator('body').innerText({timeout:2000}).catch(()=>'');
    await page.screenshot({path:path.join(config.qa,'failure.png')}).catch(()=>{});
  }
  console.error(err.stack);
  process.exitCode=1;
}).finally(async()=>{
  fs.writeFileSync(path.join(config.qa,'report.json'),JSON.stringify(report,null,2));
  await close();
});
