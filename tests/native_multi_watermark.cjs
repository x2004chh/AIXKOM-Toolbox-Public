// Uses only native_multi_watermark.py's dedicated hidden WebView2 and data root.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE);
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const connection=JSON.parse(fs.readFileSync(path.resolve(__dirname,'../build/native-multi-watermark/connection.json'),'utf8'));
const qa=connection.qa;
const report={ok:false,checks:[],errors:[],connection};
const digest=p=>crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
const pause=ms=>new Promise(r=>setTimeout(r,ms));
let browser,page;
(async()=>{
 for(let i=0;i<35;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${connection.port}`);break}catch(e){if(i===34)throw e;await pause(250)}}
 page=browser.contexts()[0].pages()[0];
 page.on('pageerror',e=>report.errors.push(e.message));
 await page.waitForFunction(()=>window.__nativeDropReady===true,{},{timeout:30000});
 const api=(name,...args)=>page.evaluate(({name,args})=>window.pywebview.api[name](...args),{name,args});
 const batch=()=>page.getByRole('checkbox',{name:'多水印分别导出',exact:true});
 const select=mark=>page.getByRole('checkbox',{name:'导出水印 '+mark.name,exact:true});
 const preview=mark=>page.getByRole('button',{name:'使用水印 '+mark.name,exact:true});
 const start=()=>page.getByRole('button',{name:'开始批量处理',exact:true});
 const width=()=>page.getByRole('spinbutton',{name:'水印宽度占比',exact:true});
 const height=()=>page.getByRole('spinbutton',{name:'水印高度占比',exact:true});
 const opacity=()=>page.getByRole('slider',{name:'不透明度',exact:true});
 const opacityValue=()=>opacity().evaluate(el=>Number(el.getAttribute('aria-valuenow')??el.value));
 const configure=async(mark,w,h,pos,alpha,color)=>{
  await preview(mark).click();
  await page.getByRole('checkbox',{name:'锁定宽高比例',exact:true}).uncheck();
  await width().fill(String(w));await height().fill(String(h));
  await page.getByRole('button',{name:pos,exact:true}).click();
  await page.getByRole('button',{name:color,exact:true}).click();
  await page.getByRole('spinbutton',{name:'水印不透明度',exact:true}).fill(String(alpha));
  assert.equal(await opacityValue(),alpha);
 };
 const verifyConfig=async(mark,w,h,pos,alpha,color)=>{
  await preview(mark).click();
  assert.equal(Number(await width().inputValue()),w,'Independent watermark width was not restored');
  assert.equal(Number(await height().inputValue()),h,'Independent watermark height was not restored');
  assert.equal(await opacityValue(),alpha,'Independent watermark opacity was not restored');
  assert.match(await page.getByRole('button',{name:pos,exact:true}).getAttribute('class'),/active/,'Independent position was not restored');
  assert.equal(await page.getByRole('button',{name:color,exact:true}).getAttribute('aria-pressed'),'true','Independent color was not restored');
 };
 await preview(connection.watermarks[0]).waitFor();
 assert.equal((await api('bootstrap')).items.length,0,'Isolated host must start empty');
 assert.equal(await batch().isChecked(),false,'Multi-watermark mode should default off');
 const cdp=await page.context().newCDPSession(page);
 const data={items:[],files:connection.folders,dragOperationsMask:1};
 for(const type of ['dragEnter','dragOver','drop'])await cdp.send('Input.dispatchDragEvent',{type,x:160,y:240,data});
 await page.waitForFunction(expected=>window.__nativeDrops.some(group=>group.length===expected.length&&expected.every(p=>group.includes(p))),connection.folders,{timeout:10000});
 await page.waitForFunction(async()=>{const b=await window.pywebview.api.bootstrap();return b.items.length===4},{},{timeout:15000});
 await page.waitForFunction(()=>document.querySelectorAll('.asset-row').length===4);
 const imported=await api('bootstrap');report.imported=imported.items;
 for(const input of connection.inputs){
  const item=imported.items.find(i=>i.path===input.path);assert.ok(item);
  assert.equal(path.resolve(item.import_root),path.resolve(input.root));
  assert.equal(item.import_folder,input.folder);assert.equal(item.relative_dir,input.relative_dir);
 }
 report.checks.push('one native drag imported two folders, four images, and preserved same-name source hierarchy');
 await configure(connection.watermarks[0],25,12,'左中',100,'纯黑');
 await batch().check();
 assert.equal(await select(connection.watermarks[0]).isChecked(),true,'Enabling should select current watermark');
 assert.equal(await select(connection.watermarks[1]).isChecked(),false);
 await select(connection.watermarks[1]).check();
 await configure(connection.watermarks[1],40,24,'右中',70,'保持原色');
 await verifyConfig(connection.watermarks[0],25,12,'左中',100,'纯黑');
 await verifyConfig(connection.watermarks[1],40,24,'右中',70,'保持原色');
 for(const mark of connection.watermarks)assert.equal(await select(mark).isChecked(),true,'Changing preview must not change export selection');
 assert.equal(await preview(connection.watermarks[1]).getAttribute('aria-pressed'),'true');
 report.checks.push('each watermark restored its own size, position, opacity and color; changing preview did not change export checkbox selections');
 for(const mark of connection.watermarks)await select(mark).uncheck();
 assert.equal(await start().isDisabled(),true,'Empty selection must disable export');
 report.checks.push('empty multi-watermark selection disables the export action');
 for(const mark of connection.watermarks)await select(mark).check();
 for(const mark of connection.watermarks)assert.equal(await select(mark).isChecked(),true,'Re-selection did not apply');
 // Let the 500 ms autosave debounce advance past the earlier identical selection.
 await page.waitForTimeout(700);
 const ids=connection.watermarks.map(m=>m.id);
 await page.waitForFunction(async expected=>{const b=await window.pywebview.api.bootstrap(),s=b.session.watermark_batch;return s?.enabled&&s.ids?.length===expected.length&&expected.every(id=>s.ids.includes(id))&&s.configs?.[expected[0]]?.width_percent===25&&s.configs?.[expected[1]]?.opacity===70},ids,{timeout:10000});
 report.before_reload=(await api('bootstrap')).session;
 await page.reload();
 await page.waitForFunction(()=>window.__nativeDropReady===true,{},{timeout:30000});
 await batch().waitFor();
 assert.equal(await batch().isChecked(),true);
 for(const mark of connection.watermarks)assert.equal(await select(mark).isChecked(),true,'Reload lost selection');
 assert.equal(await preview(connection.watermarks[1]).getAttribute('aria-pressed'),'true','Reload lost preview selection');
 await verifyConfig(connection.watermarks[0],25,12,'左中',100,'纯黑');
 await verifyConfig(connection.watermarks[1],40,24,'右中',70,'保持原色');
 report.checks.push('refresh restored batch selection and both independent configurations');
 await page.waitForFunction(()=>document.querySelectorAll('.asset-list img').length===4&&[...document.querySelectorAll('.asset-list img')].every(i=>i.complete&&i.naturalWidth));
 await page.screenshot({path:path.join(qa,'01-multi-selection.png')});
 await start().click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:60000});
 const multi=await api('progress');report.multi=multi;
 assert.equal(multi.total,8);assert.equal(multi.done,8);assert.equal(multi.success,8);assert.equal(multi.failures.length,0);
 assert.equal(multi.results.length,8);assert.equal(new Set(multi.results.map(r=>r.path)).size,8);
 for(const input of connection.inputs)for(const mark of connection.watermarks){
  const result=multi.results.find(r=>r.source===input.path&&r.watermark_id===mark.id);assert.ok(result,`Missing ${input.path}/${mark.name}`);
  assert.equal(result.watermark_name,mark.name);
  assert.equal(path.resolve(path.dirname(result.path)),path.resolve(multi.output,'批量添加水印',mark.name,input.folder,input.relative_dir));
  assert.equal(path.extname(result.path).toLowerCase(),'.png');assert.ok(fs.existsSync(result.path));
 }
 report.multi_pixels=await api('inspect_test_outputs',multi.results);assert.equal(report.multi_pixels.ok,true);
 for(const input of connection.inputs){
  const results=multi.results.filter(r=>r.source===input.path);
  assert.notEqual(digest(results[0].path),digest(results[1].path),'Distinct watermarks produced identical PNG pixels');
  assert.equal(digest(input.path),input.sha256,'Original was modified');
 }
 report.checks.push('native batch generated eight PNGs under brand/source folders; per-brand size, position, color and opacity verified in actual pixels, originals and unmarked pixels intact');
 const resultText=await page.getByRole('dialog',{name:'处理结果',exact:true}).innerText();
 for(const mark of connection.watermarks)assert.ok(resultText.includes(mark.name),'Result table should display watermark name');
 await page.screenshot({path:path.join(qa,'02-eight-results.png')});
 await page.getByRole('button',{name:'关闭结果',exact:true}).click();
 await batch().uncheck();
 await start().click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:60000});
 const single=await api('progress');report.single=single;
 assert.equal(single.total,4);assert.equal(single.done,4);assert.equal(single.success,4);assert.equal(single.failures.length,0);
 assert.equal(single.results.length,4);
 assert.ok(single.results.every(r=>r.watermark_id===connection.watermarks[1].id&&r.watermark_name===connection.watermarks[1].name));
 assert.ok(single.results.every(r=>!multi.results.some(old=>old.path===r.path)),'Single export overwrote earlier output');
 report.single_pixels=await api('inspect_test_outputs',single.results);assert.equal(report.single_pixels.ok,true);
 report.checks.push('disabling multi-watermark mode restored four-output single-watermark behavior and avoided overwrite');
 for(const input of connection.inputs)assert.equal(digest(input.path),input.sha256);
 assert.equal(report.errors.length,0,'Browser script errors were raised');
 report.ok=true;
 fs.writeFileSync(path.join(qa,'report.json'),JSON.stringify(report,null,2));
 fs.writeFileSync(path.resolve(__dirname,'../build/native-multi-watermark/latest-report.json'),JSON.stringify(report,null,2));
 console.log(JSON.stringify({ok:true,qa,checks:report.checks,multi:multi.success,single:single.success,errors:report.errors}));
 await api('finish_test');await browser.close();
})().catch(async e=>{
 report.error=e.stack;fs.writeFileSync(path.join(qa,'report.json'),JSON.stringify(report,null,2));
 if(page){try{await page.screenshot({path:path.join(qa,'failure.png')});await page.evaluate(()=>window.pywebview.api.finish_test())}catch{}}
 if(browser)try{await browser.close()}catch{}
 console.error(e);process.exit(1);
});
