// Run only against tests/native_host.py's isolated, hidden WebView2 instance.
const {chromium}=require(process.env.PLAYWRIGHT_MODULE);
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const qa=path.resolve(__dirname,'../build/native-qa');
const conn=JSON.parse(fs.readFileSync(path.join(qa,'connection.json'),'utf8'));
const fixture=path.join(conn.folder,'子目录','中文主图.png');
const folders=['货号A','货号B'].map(name=>path.join(qa,'多目录拖入',name));
const inputs=[];
const digest=p=>crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
for(const folder of folders){
 fs.mkdirSync(path.join(folder,'子目录'),{recursive:true});
 for(const relative of ['主图.png',path.join('子目录','详情.png')]){
  const file=path.join(folder,relative);fs.copyFileSync(fixture,file);
  inputs.push({path:file,root:folder,folder:path.basename(folder),relative_dir:path.dirname(relative)==='.'?'':path.dirname(relative),hash:digest(file)});
 }
}
let browser,page;
const report={ok:false,checks:[],errors:[],input_hashes:inputs};
const delay=ms=>new Promise(r=>setTimeout(r,ms));
(async()=>{
 for(let i=0;i<30;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${conn.port}`);break}catch(e){if(i===29)throw e;await delay(300)}}
 page=browser.contexts()[0].pages()[0];
 page.on('pageerror',e=>report.errors.push(e.message));
 await page.waitForFunction(()=>window.__nativeDropReady===true,{},{timeout:30000});
 await page.getByRole('button',{name:'返回工作台',exact:true}).waitFor();
 const api=(name,...args)=>page.evaluate(({name,args})=>window.pywebview.api[name](...args),{name,args});
 const initial=await api('bootstrap');assert.equal(initial.items.length,0,'Test host must start with an empty isolated session');
 const cdp=await page.context().newCDPSession(page);
 const data={items:[],files:folders,dragOperationsMask:1};
 for(const type of ['dragEnter','dragOver','drop'])await cdp.send('Input.dispatchDragEvent',{type,x:160,y:240,data});
 await page.waitForFunction(expected=>window.__nativeDrops.some(group=>group.length===expected.length&&expected.every(p=>group.includes(p))),folders,{timeout:10000});
 await page.waitForFunction(async()=>{const b=await window.pywebview.api.bootstrap();return b.items.length===4},{},{timeout:15000});
 const imported=await api('bootstrap');report.imported=imported.items;
 for(const input of inputs){
  const item=imported.items.find(i=>i.path===input.path);assert.ok(item,`Missing imported file: ${input.path}`);
  assert.equal(path.resolve(item.import_root),path.resolve(input.root),'Wrong import root');
  assert.equal(item.import_folder,input.folder,'Wrong import folder');
  assert.equal(item.relative_dir,input.relative_dir,'Subfolder hierarchy was lost');
 }
 report.checks.push('one native drop carried both folders and imported all four images with separate roots');
 await page.waitForFunction(()=>document.querySelectorAll('.asset-row').length===4);
 const rows=await page.locator('.asset-row').evaluateAll(elements=>elements.map(el=>({text:el.innerText,path:el.querySelector('.asset-open')?.title})));
 report.asset_rows=rows;
 for(const input of inputs){const row=rows.find(r=>r.path===input.path);assert.ok(row,`Missing UI row: ${input.path}`);assert.ok(row.text.includes(input.folder),`UI row lacks its origin folder: ${row.text}`);}
 report.checks.push('each UI asset row displays the correct origin folder');
 await page.getByRole('button',{name:'纯黑',exact:true}).click();
 await page.getByRole('button',{name:'等比缩放水印',exact:true}).waitFor({timeout:30000});
 await page.waitForTimeout(650);
 await page.screenshot({path:path.join(qa,'folder-import-native.png')});
 await page.getByRole('button',{name:'开始批量处理',exact:true}).click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:40000});
 const progress=await api('progress');report.progress=progress;
 assert.equal(progress.success,4);assert.equal(progress.failures.length,0);assert.equal(progress.results.length,4);
 assert.equal(new Set(progress.results.map(r=>r.path)).size,4,'Outputs should all be distinct');
 const watermarkName=imported.watermarks.find(w=>w.id==='builtin').name;
 for(const input of inputs){
  const result=progress.results.find(r=>r.source===input.path);assert.ok(result,`Missing export: ${input.path}`);
  const expectedParent=path.join(progress.output,'批量添加水印',watermarkName,input.folder,input.relative_dir);
  assert.equal(path.resolve(path.dirname(result.path)),path.resolve(expectedParent),'Export escaped its source folder group');
  assert.equal(path.extname(result.path).toLowerCase(),'.png');assert.ok(fs.existsSync(result.path));
  assert.equal(digest(input.path),input.hash,'Original input pixels or metadata were changed');
 }
 report.checks.push('four PNG exports were separated by source folder, nested subdirectories retained, originals unchanged');
 report.native_drops=await page.evaluate(()=>window.__nativeDrops);
 assert.equal(report.errors.length,0,'Unexpected browser script errors');
 report.ok=true;
 fs.writeFileSync(path.join(qa,'folder-drop-report.json'),JSON.stringify(report,null,2));
 console.log(JSON.stringify({ok:true,checks:report.checks,outputs:progress.results.map(r=>r.path),errors:report.errors}));
 await api('finish_test');await browser.close();
})().catch(async e=>{
 report.error=e.stack;fs.writeFileSync(path.join(qa,'folder-drop-report.json'),JSON.stringify(report,null,2));
 if(page){try{await page.screenshot({path:path.join(qa,'folder-drop-failure.png')});await page.evaluate(()=>window.pywebview.api.finish_test())}catch{}}
 if(browser)try{await browser.close()}catch{}
 console.error(e);process.exit(1);
});
