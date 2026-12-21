// Drives the actual, isolated production window started by native_grade.py.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {spawn} = require('node:child_process');
const readline = require('node:readline');

const runtimeModules = path.resolve(path.dirname(process.execPath), '..', 'node_modules');
const {chromium} = require(process.env.PLAYWRIGHT_MODULE ||
  require.resolve('playwright', {paths:[runtimeModules,__dirname]}));
const config = JSON.parse(fs.readFileSync(process.argv[2],'utf8'));
const report = {ok:false, checks:[], pageErrors:[], native:[], config};
const pause = ms => new Promise(r=>setTimeout(r,ms));
let page, browser;

async function connect() {
  let last;
  for (let i=0;i<100;i++) {
    try {
      browser = await chromium.connectOverCDP('http://127.0.0.1:'+config.port,{timeout:1500});
      const context = browser.contexts()[0];
      page = context.pages()[0] || await context.waitForEvent('page');
      await page.waitForFunction(()=>Boolean(window.pywebview?.api?.bootstrap),null,{timeout:15000});
      return;
    } catch (e) { last=e; await pause(200); }
  }
  throw last;
}
const api = (name,...args)=>page.evaluate(({name,args})=>window.pywebview.api[name](...args),{name,args});
const nav = title=>page.getByRole('navigation',{name:'主要导航'}).getByRole('button',{name:title,exact:true});
const grade = ()=>page.locator('.grade-page');
const button = name=>grade().getByRole('button',{name,exact:true});
const slider = ()=>grade().locator('input[type=range][aria-label="曝光"]');
const image = ()=>grade().locator('img.grade-preview-image');
const rows = ()=>grade().locator('.asset-row');

async function setExposure(ev) {
  await slider().evaluate((el,value)=>{
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;
    set.call(el,String(value));
    el.dispatchEvent(new Event('input',{bubbles:true}));
    el.dispatchEvent(new Event('change',{bubbles:true}));
  },ev);
}
async function waitColor(min,max) {
  return (await page.waitForFunction(({min,max})=>{
    const im=document.querySelector('.grade-page img.grade-preview-image');
    if (!im?.complete || !im.naturalWidth) return false;
    const c=document.createElement('canvas');c.width=c.height=1;
    const ctx=c.getContext('2d');
    ctx.drawImage(im,Math.floor(im.naturalWidth/2),Math.floor(im.naturalHeight/2),1,1,0,0,1,1);
    const rgb=Array.from(ctx.getImageData(0,0,1,1).data).slice(0,3);
    return rgb[0]>=min && rgb[0]<=max ? rgb : false;
  },{min,max},{timeout:30000,polling:50})).jsonValue();
}
async function measurePixel(ev) {
  const geometry=await image().evaluate(im=>{
    const box=im.getBoundingClientRect();
    return {x:(box.left+box.width/2)/innerWidth,y:(box.top+box.height/2)/innerHeight,
      client:[innerWidth,innerHeight],dpr:devicePixelRatio,element:[box.width,box.height],
      rendered:[im.naturalWidth,im.naturalHeight]};
  });
  const proc=spawn(config.python,['-X','utf8',path.join(__dirname,'native_grade.py'),'sample',String(config.pid),
    String(geometry.x),String(geometry.y)],{stdio:['pipe','pipe','pipe'],windowsHide:true});
  const errors=[];
  proc.stderr.on('data',b=>errors.push(b.toString()));
  const lines=readline.createInterface({input:proc.stdout})[Symbol.asyncIterator]();
  try {
    const first=await lines.next();
    assert.ok(!first.done,errors.join('')||'Screen sampler failed to start');
    const baseline=JSON.parse(first.value).baseline;
    assert.ok(ev ? (baseline[0]>64&&baseline[0]<84) : (baseline[0]>90&&baseline[0]<112),JSON.stringify({baseline,geometry,ev}));
    proc.stdin.write('go\n');
    await setExposure(ev);
    const after=await lines.next();
    assert.ok(!after.done,errors.join('')||'Screen did not change');
    const sample=JSON.parse(after.value);
    const actual=await waitColor(...(ev?[93,110]:[67,80]));
    assert.ok(actual.every((v,i)=>Math.abs(v-sample.after[i])<8),JSON.stringify({actual,sample}));
    return {ev,baseline,...sample,geometry};
  } finally {proc.stdin.end(); if(proc.exitCode===null)proc.kill();}
}

async function waitJob(tool, expected) {
  const end=Date.now()+100000;
  while(Date.now()<end) {
    const result=await api('progress');
    if(!result.running && result.failures?.length) throw Error(JSON.stringify(result.failures));
    if(!result.running && result.done && result.results.some(row=>row.path?.includes(expected))) return result.results;
    const error=await grade().locator('.grade-error').first().textContent({timeout:50}).catch(()=>null);
    if(error) throw Error(error);
    await pause(150);
  }
  throw Error('Timed out waiting for '+tool+' output');
}

async function dismissResults() {
  const close=page.getByRole('button',{name:'关闭结果',exact:true});
  // The shell polls job completion on a 650 ms timer, independently of waitJob.
  if(await close.waitFor({timeout:1500}).then(()=>true,()=>false)) await close.click();
}

async function run() {
  await connect();
  page.on('pageerror',e=>report.pageErrors.push(e.message));
  page.setDefaultTimeout(15000);
  await nav('商品调色').click();
  // Use exactly the event dispatched by the Windows drop handler, including original folder paths.
  await grade().waitFor();
  await page.evaluate(folders=>window.dispatchEvent(new CustomEvent('aixkom-files-dropped',{detail:{paths:folders}})),config.folders);
  await rows().nth(1).waitFor();
  if(!(await image().isVisible())) await rows().first().locator('.asset-open').click();
  if(config.matchOfficialSize) {
    const dpr=await page.evaluate(()=>devicePixelRatio);
    await page.addStyleTag({content:`.grade-page .grade-stage {flex:0 0 auto;height:${1080/dpr}px;}`});
    await page.waitForFunction(()=>{
      const img=document.querySelector('.grade-page img.grade-preview-image');
      if(!img?.complete) return false;
      const r=img.getBoundingClientRect();
      const onScreen=r.top>=0 && r.bottom<=innerHeight && r.left>=0 && r.right<=innerWidth;
      const panel=img.closest('.grade-panel').getBoundingClientRect();
      return onScreen && r.bottom<=panel.bottom && Math.abs(r.width*devicePixelRatio-810)<1 &&
        Math.abs(r.height*devicePixelRatio-1080)<1 && img.naturalHeight>=1080;
    });
  }
  await waitColor(67,80);
  report.checks.push('two same-name sources imported from different product folders');
  await grade().screenshot({path:path.join(config.qa,'grade.png')});
  for (const ev of [1,0,1,0,1,0,1,0]) {
    report.native.push(await measurePixel(ev));
    await pause(300);
  }
  await setExposure(1);await waitColor(93,110);
  await button('同步到勾选图片').click();
  await rows().nth(1).locator('.asset-open').click();
  await waitColor(93,110);
  assert.equal(Number(await slider().inputValue()),1);
  await button('查看原图').click();await waitColor(67,80);
  await button('查看调色图').click();await waitColor(93,110);
  await button('保存调色预设').click();
  await page.getByLabel('调色预设名称',{exact:true}).fill('本机成品测试');
  await page.getByRole('button',{name:'保存预设',exact:true}).click();
  await setExposure(0);await waitColor(67,80);
  const presets=grade().getByLabel('选择调色预设',{exact:true});
  await presets.selectOption({label:'本机成品测试'});
  await button('应用预设').click();await waitColor(93,110);
  await nav('工作台').click();await nav('商品调色').click();await waitColor(93,110);
  await pause(850);await page.reload();
  await nav('商品调色').click();await waitColor(93,110);
  await presets.selectOption({label:'本机成品测试'});
  assert.equal(Number(await slider().inputValue()),1);
  report.checks.push('batch sync, before/after, named preset application, navigation and restored session');
  await button('按当前水印导出').click();
  report.watermark=await waitJob('watermark','批量添加水印');
  assert.equal(report.watermark.length,2);
  for(const folder of config.folders) {
    const mark=report.watermark.find(v=>v.path.includes(path.sep+path.basename(folder)+path.sep));
    assert.ok(mark && mark.path.includes(path.sep+'细节'+path.sep),'Watermark provenance: '+folder);
  }
  await dismissResults();
  await button('送去主图压缩').click();
  await page.waitForFunction(()=>document.querySelector('.main-nav [aria-current=page]')?.innerText==='主图压缩');
  assert.equal(await page.locator('.asset-row:visible input:checked').count(),2);
  await page.getByRole('group',{name:'导出水印版本'}).getByRole('button',{name:'有水印 + 无水印',exact:true}).click();
  const rules=page.locator('.rule-row:visible');
  for (const row of await rules.all()) {
    const title=await row.locator('strong').innerText();
    const needed=['1比1主图','3比4主图'].includes(title);
    await row.locator('input').setChecked(needed);
  }
  await page.getByRole('button',{name:'开始批量处理',exact:true}).click();
  report.compressor=await waitJob('compressor','商品图压缩');
  assert.equal(report.compressor.length,8);
  for(const folder of config.folders) for(const ratio of ['1比1','3比4']) for(const mark of ['有水印','无水印']) {
    assert.ok(report.compressor.some(r=>r.path.includes(path.join(mark,path.basename(folder),ratio)+path.sep)));
  }
  report.checks.push('2 direct watermark exports and 8 compression variants kept product groups');
  const snapshot = await api('bootstrap');
  report.appVersion=snapshot.version;
  report.staged=snapshot.items.filter(i=>i.editor_copy || i.grade_copy);
  assert.deepEqual(report.pageErrors,[]);
  report.ok=true;
}
module.exports = {connect, api, nav, grade, rows, slider, getPage:()=>page, close:()=>browser?.close()};

if (require.main === module) run().catch(async err=>{
  report.error=err.stack;console.error(err.stack);
  if(page) {
    report.visible=await page.locator('body').innerText({timeout:2000}).catch(()=>'');
    await page.screenshot({path:path.join(config.qa,'failure.png')}).catch(()=>{});
  }
  process.exitCode=1;
}).finally(async()=>{
  fs.writeFileSync(path.join(config.qa,'report.json'),JSON.stringify(report,null,2));
  if(browser) await browser.close();
});
