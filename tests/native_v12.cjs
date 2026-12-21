const {chromium}=require(process.env.PLAYWRIGHT_MODULE);
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const qa=path.resolve(__dirname,'../build/native-qa');
const conn=JSON.parse(fs.readFileSync(path.join(qa,'connection.json'),'utf8'));
let browser,page;
const report={errors:[],checks:[]};
const pause=ms=>new Promise(r=>setTimeout(r,ms));
(async()=>{
 for(let i=0;i<30;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${conn.port}`);break}catch(e){if(i===29)throw e;await pause(300)}}
 page=browser.contexts()[0].pages()[0];
 page.on('pageerror',e=>report.errors.push(e.message));
 await page.waitForFunction(()=>window.__nativeDropReady===true,{},{timeout:30000});
 await page.getByRole('button',{name:'返回工作台',exact:true}).waitFor();
 const api=(name,...args)=>page.evaluate(({name,args})=>window.pywebview.api[name](...args),{name,args});
 const cdp=await page.context().newCDPSession(page);
 for(const file of [conn.file,conn.folder]){
  const data={items:[],files:[file],dragOperationsMask:1};
  for(const type of ['dragEnter','dragOver','drop'])await cdp.send('Input.dispatchDragEvent',{type,x:160,y:240,data});
  await page.waitForFunction(p=>window.__nativeDrops.some(paths=>paths.includes(p)),file,{timeout:10000});
  await page.waitForFunction(async p=>(await window.pywebview.api.bootstrap()).items.some(i=>i.path.startsWith(p)),file,{timeout:10000});
 }
 await page.waitForFunction(()=>document.querySelectorAll('.asset-list img').length===2&&[...document.querySelectorAll('.asset-list img')].every(i=>i.complete&&i.naturalWidth));
 report.checks.push('native file and folder drag, real thumbnails');
 await page.getByRole('button',{name:'纯黑',exact:true}).click();
 await page.getByRole('button',{name:'居中',exact:true}).click();
 await page.getByRole('button',{name:'等比缩放水印',exact:true}).waitFor();
 await page.getByRole('checkbox',{name:'锁定宽高比例',exact:true}).uncheck();
 const width=page.getByRole('spinbutton',{name:'水印宽度占比',exact:true});
 const height=page.getByRole('spinbutton',{name:'水印高度占比',exact:true});
 await width.fill('35');await height.fill('12');
 await page.waitForFunction(()=>Math.abs(parseFloat(document.querySelector('.watermark-transform').style.width)-35)<.01&&Math.abs(parseFloat(document.querySelector('.watermark-transform').style.height)-12)<.01);
 report.checks.push('numeric width and height immediately update preview');
 const read=async()=>({w:parseFloat(await width.inputValue()),h:parseFloat(await height.inputValue())});
 const dragHandle=async(name,dx,dy)=>{
  const before=await read(),box=await page.getByRole('button',{name,exact:true}).boundingBox();assert.ok(box);
  await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await page.mouse.down();
  await page.mouse.move(box.x+box.width/2+dx,box.y+box.height/2+dy,{steps:8});
  await page.waitForFunction(({w,h})=>{const a=document.querySelector('input[aria-label="水印宽度占比"]'),b=document.querySelector('input[aria-label="水印高度占比"]');return Math.abs(Number(a.value)-w)>.05||Math.abs(Number(b.value)-h)>.05},before);
  const during=await read();
  const css=await page.locator('.watermark-transform').evaluate(el=>({w:parseFloat(el.style.width),h:parseFloat(el.style.height)}));
  assert.ok(Math.abs(during.w-css.w)<.011&&Math.abs(during.h-css.h)<.011,'Side values must follow CSS while mouse is held');
  await page.mouse.up();
  report.checks.push({name,before,during,css,observedBeforeMouseUp:true});
  return{before,during};
 };
 let d=await dragHandle('等比缩放水印',45,25);
 assert.ok(Math.abs(d.before.w/d.before.h-d.during.w/d.during.h)<.015,'Proportional resize changed aspect');
 d=await dragHandle('拉伸水印宽度',35,0);
 assert.ok(Math.abs(d.during.h-d.before.h)<.011&&d.during.w>d.before.w,'Width handle altered height');
 d=await dragHandle('拉伸水印高度',0,35);
 assert.ok(Math.abs(d.during.w-d.before.w)<.011&&d.during.h>d.before.h,'Height handle altered width');
 await width.fill('40');await height.fill('20');
 await page.waitForFunction(()=>parseFloat(document.querySelector('.watermark-transform').style.width)===40&&parseFloat(document.querySelector('.watermark-transform').style.height)===20);
 await page.waitForTimeout(700);
 await page.screenshot({path:path.join(qa,'v12-watermark-native.png')});
 await page.getByRole('button',{name:'开始批量处理',exact:true}).click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:30000});
 report.watermark=await api('progress');
 assert.equal(report.watermark.success,2);assert.equal(report.watermark.failures.length,0);
 for(const result of report.watermark.results){assert.ok(result.path.toLowerCase().endsWith('.png'));assert.ok(result.path.includes('批量添加水印'));assert.ok(!result.path.includes('未分类'));assert.ok(fs.existsSync(result.path));}
 assert.deepEqual(report.watermark.results.map(r=>[r.width,r.height]),[[1200,900],[800,1000]]);
 report.checks.push('native batch export retained dimensions and wrote lossless PNG');
 await page.getByRole('button',{name:'关闭结果',exact:true}).click();
 await page.getByRole('button',{name:'主图压缩',exact:true}).click();
 const ruleChecks=page.locator('.rule-row input[type="checkbox"]');
 for(let i=1;i<await ruleChecks.count();i++)await ruleChecks.nth(i).uncheck();
 await page.getByRole('button',{name:'有水印 + 无水印',exact:true}).click();
 await page.getByRole('checkbox',{name:'选择 中文主图.png',exact:true}).uncheck();
 await page.getByRole('button',{name:'开始批量处理',exact:true}).click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:60000});
 report.compressor=await api('progress');
 assert.equal(report.compressor.success,2);assert.equal(report.compressor.failures.length,0);
 assert.deepEqual(report.compressor.results.map(r=>r.watermark_variant).sort(),['with','without']);
 assert.ok(report.compressor.results.every(r=>r.path.includes('商品图压缩')));
 report.checks.push('native compressor exported both watermark variants to separate paths');
 report.nativeDrops=await page.evaluate(()=>window.__nativeDrops);
 assert.equal(report.errors.length,0);
 report.ok=true;
 fs.writeFileSync(path.join(qa,'v12-report.json'),JSON.stringify(report,null,2));
 console.log(JSON.stringify({ok:true,checks:report.checks,watermark:report.watermark.success,compressor:report.compressor.success}));
 await api('finish_test');await browser.close();
})().catch(async e=>{
 report.ok=false;report.error=e.stack;fs.writeFileSync(path.join(qa,'v12-report.json'),JSON.stringify(report,null,2));
 if(page){try{await page.screenshot({path:path.join(qa,'v12-failure.png')});await page.evaluate(()=>window.pywebview.api.finish_test())}catch{}}
 if(browser)try{await browser.close()}catch{}
 console.error(e);process.exit(1);
});
