// Drive the actual HTML range controls, then compare the settled preview to a watermarked export.
const assert = require('node:assert/strict');
const {spawn,execFileSync} = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const readline = require('node:readline');
const root = path.resolve(__dirname,'..');
const {chromium} = require(process.env.PLAYWRIGHT_MODULE || require.resolve('playwright',{
  paths:[path.join(path.dirname(process.execPath),'../node_modules'),__dirname],
}));
const web = process.argv[2] === '--web';
const fixture = process.argv.includes('--baseline') ? 'grade-hsl-old' : 'grade-hsl';
const config = web ? {qa:path.join(root,'build/ui-qa-'+fixture), python:path.resolve(root,'../.build_venv/Scripts/python.exe')} :
  JSON.parse(fs.readFileSync(process.argv[2],'utf8'));
const colors = [[198,35,35],[29,58,207],[39,39,39],[95,95,95],[153,153,153],[205,205,205]];
const diff = (a,b) => Math.max(...a.map((v,i)=>Math.abs(v-b[i])));
const pause = ms => new Promise(r=>setTimeout(r,ms));
let child, browser;

async function open() {
  if(web) {
    child=spawn(config.python,['-X','utf8',process.env.AIXKOM_UI_SERVER || path.join(__dirname,'ui_server.py'),fixture,process.argv[3]],
      {cwd:root,windowsHide:true,stdio:['ignore','pipe','inherit']});
    const lines=readline.createInterface({input:child.stdout});
    let url;
    for await (const line of lines) if(line.startsWith('http://127.0.0.1:')) {url=line;break;}
    if(!url)throw Error('Missing localhost test server');
    browser=await chromium.launch({headless:true,executablePath:process.env.CHROME_PATH ||
      path.join(process.env.ProgramFiles,'Google/Chrome/Application/chrome.exe')});
    const page=await browser.newPage({viewport:{width:1540,height:960}});
    await page.addInitScript(()=>{window.pywebview={api:new Proxy({}, {get:(_,name)=>(...args)=>fetch('/api',{
      method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({name,args})
    }).then(r=>r.json())})}});
    await page.goto(url);
    return page;
  }
  for(let attempt=0;attempt<100;attempt++) {
    try {browser=await chromium.connectOverCDP('http://127.0.0.1:'+config.port,{timeout:1000});break;}
    catch {await pause(120)}
  }
  const context=browser.contexts()[0];
  return context.pages()[0] || await context.waitForEvent('page');
}

async function check() {
  const page = await open();
  await page.waitForFunction(()=>Boolean(window.pywebview?.api));
  const errors=[];
  page.on('pageerror', e=>errors.push(e.message));
  await page.getByRole('button',{name:'商品调色',exact:true}).click();
  const area=page.locator('.grade-page');
  if(!web) {
    const source=path.join(config.qa,'颜色测试.png');
    const png=await page.evaluate(colors=>{
      const c=document.createElement('canvas');c.width=600;c.height=320;
      const ctx=c.getContext('2d');colors.forEach((rgb,i)=>{
        ctx.fillStyle='rgb('+rgb.join(',')+')';ctx.fillRect(i*100,0,100,320);
      });return c.toDataURL('image/png').split(',')[1];
    },colors);
    fs.writeFileSync(source,Buffer.from(png,'base64'));
    await page.evaluate(file=>window.dispatchEvent(new CustomEvent('aixkom-files-dropped',{detail:{paths:[file]}})),source);
  }
  const img=area.locator('.grade-preview-image');
  const baseline=process.argv.includes('--baseline');
  const gestures={};
  async function settled() {
    await page.waitForFunction(old=>{
      const img=document.querySelector('.grade-preview-image');
      return img?.complete && img.naturalWidth && (old || img.dataset.quality==='final');
    },baseline,{timeout:18000});
    if(baseline)await pause(1400);
    return img.evaluate(im=>{
      const canvas=document.createElement('canvas');canvas.width=6;canvas.height=1;
      const ctx=canvas.getContext('2d');
      for(let i=0;i<6;i++)ctx.drawImage(im,Math.floor(im.naturalWidth*(i+.5)/6),Math.floor(im.naturalHeight*.5),1,1,i,0,1,1);
      const row=ctx.getImageData(0,0,6,1).data;
      return Array.from({length:6},(_,i)=>Array.from(row.slice(i*4,i*4+3)));
    });
  }
  async function drag(label, end) {
    const slider=area.getByRole('slider',{name:label,exact:true});
    await slider.scrollIntoViewIfNeeded();
    const box=await slider.boundingBox();
    const y=box.y+box.height/2;
    await page.mouse.move(box.x+box.width/2,y);await page.mouse.down();
    const sampleColumn={'颜色饱和度':0, '颜色明度':1, '亮调':4}[label];
    await page.evaluate(col=>{
      const data={active:true,trace:[],seen:null};
      window.__gradeGesture=data;
      const ctx=document.createElement('canvas').getContext('2d');
      function sample() {
        if(!data.active)return;
        const img=document.querySelector('.grade-preview-image');
        if(img?.complete && img.naturalWidth && img.currentSrc!==data.seen){
          data.seen=img.currentSrc;
          ctx.drawImage(img,Math.floor(img.naturalWidth*col),Math.floor(img.naturalHeight*.5),1,1,0,0,1,1);
          const rgb=Array.from(ctx.getImageData(0,0,1,1).data).slice(0,3).join(',');
          if (rgb!==data.trace.at(-1))data.trace.push(rgb);
        }
        requestAnimationFrame(sample);
      }
      sample();
    },(sampleColumn+0.5)/6);
    await page.mouse.move(box.x+box.width*end,y,{steps:35});
    gestures[label]=await page.evaluate(()=>{
      const trace=window.__gradeGesture;trace.active=false;return trace.trace;
    });
    await page.mouse.up();
    assert.ok(Math.abs(Number(await slider.inputValue()))>=65,label+' did not change');
    return settled();
  }
  const original=await settled();
  assert.ok(original.every((color,i)=>diff(color,colors[i])<=2),'Unexpected source swatches');
  await area.locator('summary',{hasText:'分色调节'}).click();
  if(!baseline){
    await area.getByRole('button',{name:'从原图取色',exact:true}).click();
    await area.getByText('点击原图中要调色的面料。').waitFor();
    const box=await img.boundingBox();
    await page.mouse.click(box.x+box.width/12,box.y+box.height/2);
    assert.equal(await area.getByRole('button',{name:'红色',exact:true}).getAttribute('aria-pressed'),'true');
  } else await area.getByRole('button',{name:'红色',exact:true}).click();
  const red=await drag('颜色饱和度',.09);
  assert.ok(diff(red[0],colors[0])>30 && diff(red[1],colors[1])<4,'Red selectivity '+JSON.stringify(red));
  await area.getByRole('button',{name:'蓝色',exact:true}).click();
  if(!baseline){
    await area.getByRole('button',{name:'从原图取色',exact:true}).click();
    await area.getByText('点击原图中要调色的面料。').waitFor();
    const full=await settled();
    assert.ok(full.every((color,i)=>diff(color,colors[i])<=2),'Picker must display the original colors');
    const box=await img.boundingBox();
    await page.mouse.click(box.x+box.width/12,box.y+box.height/2);
    assert.equal(await area.getByRole('button',{name:'红色',exact:true}).getAttribute('aria-pressed'),'true');
    assert.ok(diff((await settled())[0],red[0])<=1,'Picker must restore the graded view');
    await area.getByRole('button',{name:'蓝色',exact:true}).click();
  }
  const blue=await drag('颜色明度',.91);
  assert.ok(diff(blue[1],colors[1])>20 && diff(blue[0],red[0])<4,'Blue selectivity');
  await area.locator('summary',{hasText:'分段曲线'}).click();
  const adjusted=await drag('亮调',.91);
  assert.ok(adjusted[4][0]-blue[4][0]>20 && diff(adjusted[2],blue[2])<4,'Tone region');
  await area.getByRole('button',{name:'按当前水印导出',exact:true}).click();
  let task;
  const end = Date.now()+60000;
  while(Date.now()<end) {
    task=await page.evaluate(()=>window.pywebview.api.progress());
    if(task.failures?.length)throw Error(JSON.stringify(task.failures));
    if(!task.running && task.success===1 && task.results?.[0]?.path) break;
    const error=await area.locator('.grade-error').textContent({timeout:100}).catch(()=>null);
    if(error)throw Error(error);
    await pause(150);
  }
  assert.ok(task?.results?.[0]?.path,'Watermarked output missing');
  const out=task.results[0].path;
  const exported=JSON.parse(execFileSync(config.python,['-c',
    "import json,sys;from PIL import Image;im=Image.open(sys.argv[1]).convert('RGB');print(json.dumps([im.getpixel((int(im.width*(i+.5)/6),int(im.height*.5))) for i in range(6)]))",out],{encoding:'utf8'}));
  assert.ok(exported.every((rgb,i)=>diff(rgb,adjusted[i])<=3),'Preview vs downstream PNG pixels');
  assert.deepEqual(errors,[]);
  const report={ok:true,original,red,blue,adjusted,exported,output:out,gestures,errors};
  fs.writeFileSync(path.join(config.qa,'report.json'),JSON.stringify(report,null,2));
  console.log(JSON.stringify(report));
}
check().catch(e=>{console.error(e);process.exitCode=1}).finally(async()=>{
  try {if(browser)await browser.close()} finally {if(child)child.kill()}
});
