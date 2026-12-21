// Force out-of-order native replies against the real built React page.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const moduleRoots = [path.resolve(path.dirname(process.execPath), '..', 'node_modules'), __dirname];
const {chromium} = require(process.env.PLAYWRIGHT_MODULE || require.resolve('playwright', {paths:moduleRoots}));
const dist = path.resolve(process.argv[2] || path.join(__dirname, '../source/ui_dist'));
const types = {'.html':'text/html','.js':'text/javascript','.css':'text/css'};

(async () => {
  const browser = await chromium.launch({channel:'msedge',headless:true});
  try {
    const page = await browser.newPage({viewport:{width:1400,height:900}});
    page.setDefaultTimeout(7000);
    page.on('pageerror', err=>console.error(err));
    await page.route('http://toolbox.test/**', route => {
      const resource = new URL(route.request().url()).pathname.slice(1) || 'index.html';
      const file = path.join(dist, resource);
      return fs.existsSync(file) ? route.fulfill({path:file,contentType:types[path.extname(file)]}) : route.fulfill({status:404});
    });
    await page.addInitScript(() => {
      const items = ['A','B'].map(id => ({id,path:id+'.jpg',name:id+'.jpg',width:900,height:1200}));
      const pixel = color => {
        const c = document.createElement('canvas');
        c.width=c.height=16;
        const ctx=c.getContext('2d');ctx.fillStyle=color;ctx.fillRect(0,0,16,16);
        return c.toDataURL();
      };
      window.renders = [];
      window.pywebview = {api:{
        bootstrap:async()=>({items,session:{tool:'color-grade'}}),
        progress:async()=>({running:false}), save_session:async()=>({}),
        thumbnails:async ids=>({thumbnails:Object.fromEntries(ids.map(id=>[id,pixel('#777')]))}),
        grade_preview:(id,settings,edge,final)=>new Promise(resolve=>{
          window.renders.push({id,final,settings,done:false,reply(color){
            this.done=true;resolve({url:pixel(color)});
          }});
        })
      }};
    });
    await page.goto('http://toolbox.test/');
    const reply = async (id, final, color) => {
      const job = await page.waitForFunction(([id,final])=>window.renders.find(j=>!j.done&&j.id===id&&j.final===final),[id,final]);
      await job.evaluate((j,color)=>j.reply(color),color);
    };
    const visible = async (quality,color) => {
      await page.waitForFunction(([quality,rgb])=>{
        const i=document.querySelector('.grade-preview-image');
        if(i?.dataset.quality!==quality || !i.complete || !i.naturalWidth)return false;
        const c=document.createElement('canvas');c.width=c.height=1;
        const ctx=c.getContext('2d');ctx.drawImage(i,0,0,1,1);
        return String(ctx.getImageData(0,0,1,1).data.slice(0,3))===rgb;
      },[quality,color]).catch(async error=>{
        console.error(await page.evaluate(()=>({jobs:window.renders.map(j=>[j.id,j.final,j.done]),
          image:document.querySelector('.grade-preview-image')?.outerHTML.slice(0,340),
          status:document.querySelector('.grade-stage')?.innerText})));
        throw error;
      });
    };
    await reply('A',false,'#e00000');
    await visible('draft','224,0,0');
    await page.waitForFunction(()=>window.renders.some(j=>j.id==='A'&&j.final&&!j.done));
    await page.locator('.asset-open[title="B.jpg"]').click();
    await reply('B',false,'#0000c0'); // This must execute even while A's final is stalled.
    await visible('draft','0,0,192');
    await reply('A',true,'#00ef00');
    await visible('draft','0,0,192');
    await reply('B',true,'#0000ff');
    await visible('final','0,0,255');
    await page.locator('.asset-open[title="A.jpg"]').click();
    await reply('A',false,'#e00000');
    await reply('A',true,'#ff0000');
    await visible('final','255,0,0');
    const calls = await page.evaluate(()=>window.renders.length);
    await page.locator('.asset-open[title="B.jpg"]').click();
    await visible('final','0,0,255');
    assert.equal(await page.evaluate(()=>window.renders.length),calls);
    console.log('Passed: independent render lanes, late-photo rejection, accurate settled frame and instant cached revisit');
  } finally { await browser.close(); }
})().catch(error=>{console.error(error);process.exitCode=1});
