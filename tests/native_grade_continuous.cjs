// Exercise actual range pointer input in the packaged WebView2, and measure the
// center of its picture on the physical screen independently of the DOM.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {spawn} = require('node:child_process');
const {createInterface} = require('node:readline');
const {connect,api,nav,grade,rows,getPage,close} = require('./native_grade.cjs');
const config = JSON.parse(fs.readFileSync(process.argv[2],'utf8'));
const sleep = ms => new Promise(resolve=>setTimeout(resolve,ms));
const clock = () => performance.timeOrigin + performance.now();
const report = {ok:false,config,drags:[],switches:[],errors:[]};
const round = n => Math.round(100*n)/100;
const near = (a,b,tolerance=4) => a.every((v,i)=>Math.abs(v-b[i])<=tolerance);
let page,geometry;

async function trace(duration,action) {
  const child=spawn(config.python,['-X','utf8',path.join(__dirname,'native_grade.py'),'sample',
    String(config.pid),String(geometry.x),String(geometry.y),'--duration',String(duration)],
    {stdio:['pipe','pipe','pipe'],windowsHide:true});
  let stderr='';
  child.stderr.on('data',d=>stderr+=d);
  const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
  try {
    const ready=await lines.next();
    assert(!ready.done,stderr);
    const base=JSON.parse(ready.value).baseline;
    child.stdin.write('go\n');
    await sleep(100);
    const metadata=await action();
    const result=await lines.next();
    assert(!result.done,stderr);
    return {...metadata,base,...JSON.parse(result.value)};
  } finally {
    child.stdin.end();
    if(child.exitCode===null)child.kill();
  }
}

async function selectAsset(index,color) {
  const row=rows().filter({has:page.locator('.asset-open[title='+JSON.stringify(config.originals[index].path)+']')});
  // CSS string escaping for Windows path backslashes is handled by JSON.stringify.
  const click=await trace(4,async()=>{
    await row.scrollIntoViewIfNeeded();
    const start=clock();
    await row.locator('.asset-open').click({force:true});
    return {start};
  });
  const changed=click.events.find(([ms,pixel])=>ms>=click.start&&near(pixel,color));
  assert(changed,JSON.stringify({click,color}));
  report.switches.push({index,ms:round(changed[0]-click.start),base:click.base,target:color,
    sampleCount:click.sampleCount,maxPollGapMs:click.maxPollGapMs});
}

async function drag(direction,label,key,controlled=false) {
  const range=grade().getByRole('slider',{name:label,exact:true});
  await range.scrollIntoViewIfNeeded();
  const box=await range.boundingBox();
  const y=box.y+box.height/2;
  const a=box.x+box.width*(direction===1?.24:.76);
  const b=box.x+box.width*(direction===1?.76:.24);
  await page.mouse.click(a,y);
  await sleep(1400);
  await range.evaluate(el=>{
    window.gradeInputTimes=[];
    window.gradeFinalTimes=[];
    const picture=document.querySelector('.grade-image-area');
    const lastTime=()=>{if(picture.querySelector('[data-quality="final"]'))window.gradeFinalTimes.push(performance.timeOrigin+performance.now())};
    window.gradeQualityWatcher=new MutationObserver(lastTime);
    window.gradeQualityWatcher.observe(picture,{attributes:true,subtree:true,attributeFilter:['data-quality','src']});
    window.gradePointerTypes=[];
    window.gradePointerTracer=e=>window.gradePointerTypes.push([e.type,performance.timeOrigin+performance.now()]);
    for(const name of ['pointerdown','pointerup','blur','pointercancel'])el.addEventListener(name,window.gradePointerTracer);
    el.addEventListener('input',window.gradeTracer=()=>window.gradeInputTimes.push(
      [performance.timeOrigin+performance.now(),Number(el.value)]));
  });
  const cdp=await page.context().newCDPSession(page);
  const mouse=(type,x,pressed)=>cdp.send('Input.dispatchMouseEvent',{
    type,x,y,button: type==='mouseMoved'?'none':'left',buttons:pressed?1:0,clickCount:type==='mouseMoved'?0:1});
  const t=await trace(config.serialPointer?6:4.2,async()=>{
    if(config.serialPointer) {
      await page.mouse.move(a,y);
      await page.mouse.down();
    } else {
      await mouse('mouseMoved',a,false);
      await mouse('mousePressed',a,true);
    }
    const start=clock();
    if(controlled) {
      // Keep every value identical between builds even if real pointer events
      // are coalesced by WebView2. This is a separate, explicitly marked run.
      await range.evaluate(async (el,direction)=>{
        const low=Number(el.min),high=Number(el.max);
        const setter=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set;
        const start=performance.now();
        for(let i=1;i<=90;i++){
          await new Promise(resolve=>setTimeout(resolve,Math.max(0,start+i*16.7-performance.now())));
          const f=direction===1?.24+.52*i/90:.76-.52*i/90;
          setter.call(el,String(low+f*(high-low)));
          el.dispatchEvent(new Event('input',{bubbles:true}));
        }
      },direction);
    } else if(config.serialPointer){
      for(let i=1;i<=90;i++){
        await sleep(Math.max(0,start+i*16.7-clock()));
        await page.mouse.move(a+(b-a)*i/90,y);
      }
    } else {
      const sent=[];
      for(let i=1;i<=90;i++){
        const due=start+i*16.7;
        await sleep(Math.max(0,due-clock()));
        sent.push(mouse('mouseMoved',a+(b-a)*i/90,true));
      }
      await Promise.all(sent);
    }
    if(config.serialPointer) await page.mouse.up();
    else await mouse('mouseReleased',b,false);
    const end=clock();
    const inputs=await range.evaluate(el=>{
      el.removeEventListener('input',window.gradeTracer);
      for(const name of ['pointerdown','pointerup','blur','pointercancel'])el.removeEventListener(name,window.gradePointerTracer);
      return window.gradeInputTimes;
    });
    const debug=await range.evaluate(el=>({focused:document.hasFocus(),events:window.gradePointerTypes,range:el.value}));
    return {start,end,inputs,debug};
  });
  await cdp.detach();
  // Report coalesced OS input separately. Only the controlled experiment
  // requires the same input history for both builds.
  assert(t.inputs.length>=(controlled?85:1),'Too few actual slider values changed: '+JSON.stringify({box,inputs:t.inputs.length,debug:t.debug}));
  const firstInput=t.inputs[0][0];
  const active=t.events.filter(([ms])=>ms>=firstInput&&ms<=t.end);
  const times=[firstInput,...active.map(e=>e[0]),t.end];
  const duration=t.end-firstInput;
  const final=t.events.at(-1)?.[1]||t.base;
  const lastIncorrect=t.events.findLastIndex(([,pixel])=>!near(pixel,final,2));
  const converged=t.events[lastIncorrect+1]?.[0];
  const value=Number(await range.inputValue());
  const finalTimes=await page.evaluate(()=>{window.gradeQualityWatcher.disconnect();return window.gradeFinalTimes});
  report.drags.push({direction,key,mode:controlled?'controlled-values':config.serialPointer?'serial-pointer':'pointer',
    value,inputChanges:t.inputs.length,pointerMs:round(duration),
    inputTailMs:round(Math.max(0,t.end-t.inputs.at(-1)[0])),
    changes:active.length,changesPerSecond:round(active.length*1000/duration),
    firstVisibleMs:active.length?round(active[0][0]-firstInput):null,
    longestGapMs:round(Math.max(...times.slice(1).map((v,i)=>v-times[i]))),
    releaseToFinalColorMs:converged?round(Math.max(0,converged-t.end)):null,
    releaseToExactFrameMs:finalTimes.some(ms=>ms>=t.end)?round(finalTimes.find(ms=>ms>=t.end)-t.end):null,
    settled:final,baseline:t.base,sampleCount:t.sampleCount,maxPollGapMs:t.maxPollGapMs,raw:t});
}

async function run() {
  await connect();page=getPage();
  if(config.rendererCpuRate>1) {
    const cdp=await page.context().newCDPSession(page);
    await cdp.send('Emulation.setCPUThrottlingRate',{rate:config.rendererCpuRate});
  }
  page.on('pageerror',e=>report.errors.push(e.message));
  await nav('商品调色').click();
  await page.evaluate(folders=>window.dispatchEvent(new CustomEvent('aixkom-files-dropped',{detail:{paths:folders}})),config.folders);
  await rows().nth(23).waitFor();
  const small=rows().filter({has:page.locator('.asset-open[title='+JSON.stringify(config.originals[0].path)+']')});
  await small.locator('.asset-open').click({force:true});
  await grade().locator('.grade-image-area').waitFor();
  await sleep(1500);
  geometry=await grade().locator('.grade-image-area').evaluate(el=>{
    const r=el.getBoundingClientRect();
    return {x:(r.x+r.width/2)/innerWidth,y:(r.y+r.height/2)/innerHeight,width:r.width*devicePixelRatio,
      height:r.height*devicePixelRatio,dpr:devicePixelRatio,viewport:[innerWidth,innerHeight]};
  });
  report.geometry=geometry;
  await selectAsset(1,[94,76,57]);
  if(config.serialPointer) {
    for (const direction of [1,-1]) await drag(direction,'曝光','light.exposure');
  } else {
    await selectAsset(0,[72,97,119]);
    await selectAsset(1,[94,76,57]);
    await drag(1,'曝光','light.exposure');
    for (const direction of [-1,1]) await drag(direction,'曝光','light.exposure',true);
    await grade().getByRole('button',{name:'重置',exact:true}).click();
    await sleep(1250);
    for (const direction of [1,-1]) await drag(direction,'对比度','light.contrast',true);
  }
  const selected=await grade().locator('.asset-row.active').getAttribute('data-id');
  for (const result of report.drags){
    const staged=await api('grade_stage',selected,{[result.key]:result.value});
    assert(staged?.item?.path,JSON.stringify(staged));
    result.master=staged.item.path;
  }
  assert.equal(report.errors.length,0,report.errors.join('\n'));
  report.ok=true;
}
run().catch(async e=>{
  report.error=e.stack;
  console.error(e.stack);
  if(page)await page.screenshot({path:path.join(config.qa,'failure.png')}).catch(()=>{});
  process.exitCode=1;
}).finally(async()=>{
  fs.writeFileSync(path.join(config.qa,'report.json'),JSON.stringify(report,null,2));
  await close();
});
