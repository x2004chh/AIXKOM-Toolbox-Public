const {chromium}=require(process.env.PLAYWRIGHT_MODULE);
const fs=require('node:fs'),path=require('node:path');
const qa=path.resolve(__dirname,'../build/native-qa');
const conn=JSON.parse(fs.readFileSync(path.join(qa,'connection.json'),'utf8'));
(async()=>{
 const browser=await chromium.connectOverCDP(`http://127.0.0.1:${conn.port}`);
 const page=browser.contexts()[0].pages()[0];
 await page.waitForFunction(()=>window.__nativeDropReady===true,{},{timeout:30000});
 await page.getByRole('button',{name:'返回工作台'}).waitFor();
 const cdp=await page.context().newCDPSession(page);
 const errors=[];page.on('pageerror',e=>errors.push(e.message));
 for (const file of [conn.file,conn.folder]) {
   const data={items:[],files:[file],dragOperationsMask:1};
   for(const type of ['dragEnter','dragOver','drop'])await cdp.send('Input.dispatchDragEvent',{type,x:160,y:240,data});
   await page.waitForFunction(p=>window.__nativeDrops.some(paths=>paths.includes(p)),file,{timeout:10000});
   await page.waitForFunction(async p=>{const r=await window.pywebview.api.bootstrap();return r.items.some(i=>i.path.startsWith(p))},file,{timeout:10000});
 }
 await page.waitForFunction(()=>document.querySelectorAll('.asset-list img').length===2&&[...document.querySelectorAll('.asset-list img')].every(i=>i.complete&&i.naturalWidth));
 await page.getByRole('button',{name:'纯黑',exact:true}).click();
 await page.waitForFunction(()=>!document.querySelector('.preview-canvas.is-loading')&&document.querySelector('[aria-label="拖动水印位置"]'));
 const box=await page.getByRole('button',{name:'拖动水印位置',exact:true}).boundingBox();
 await page.mouse.move(box.x+box.width/2,box.y+box.height/2);await page.mouse.down();
 await page.mouse.move(box.x+box.width/2-90,box.y+box.height/2-80,{steps:8});await page.mouse.up();
 await page.getByRole('textbox',{name:'图片分类备注'}).fill('原生拖入验证');
 await page.getByRole('button',{name:'应用到已选 2 张',exact:true}).click();
 await page.waitForFunction(async()=>{const r=await window.pywebview.api.bootstrap();return r.items.every(i=>i.category==='原生拖入验证')});
 await page.waitForTimeout(650);
 const before=await page.evaluate(()=>window.pywebview.api.bootstrap());
 if(before.session.watermark.position!=='自由')throw Error('Native pointer drag did not update coordinates');
 await page.getByRole('button',{name:'开始批量处理',exact:true}).click();
 await page.getByRole('dialog',{name:'处理结果',exact:true}).waitFor({timeout:30000});
 const progress=await page.evaluate(()=>window.pywebview.api.progress());
 if(progress.success!==2||progress.failures.length)throw Error('Native UI export failed');
 const result={nativeDrops:await page.evaluate(()=>window.__nativeDrops),imported:before.items,position:before.session.watermark,progress,errors};
 fs.writeFileSync(path.join(qa,'drop-report.json'),JSON.stringify(result,null,2));
 console.log(JSON.stringify(result));
 await page.evaluate(()=>window.pywebview.api.finish_test());
 await browser.close();
})().catch(e=>{console.error(e);process.exit(1)});
