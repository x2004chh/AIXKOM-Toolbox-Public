const { chromium } = require(process.argv[2]);
const readline = require('node:readline');
const entry = 'https://fxg.jinritemai.com/ffa/g/list';
const scenario = process.argv[4];
const html = `<!DOCTYPE html><meta charset="UTF-8">
<button id="rc-tabs-7-tab-onSale" role="tab" aria-selected="true" aria-controls="list">售卖中</button>
<section><input placeholder="商品名称/商品ID/商家编码" value="有筛选"><button id="reset">重置</button><button id="query">查询</button></section>
<div id="list"></div><div id="results"><span id="total"></span><table><thead><tr><th>商品信息</th></tr></thead><tbody></tbody></table>
<button id="prev" title="上一页" disabled>上一页</button><button id="next" title="下一页">下一页</button></div>
<script>
let page=0;
const scenario=${JSON.stringify(scenario)};
window.writeCount=0;
function render() {
 const first='2000000000000002896',second='2000000000000002997';
 document.querySelector('#total').textContent='共 '+(scenario==='empty'?0:scenario==='short'?3:2)+' 件商品';
 document.querySelector('tbody').innerHTML=scenario==='empty'?'':'<tr><td>假两件长衫 ID：'+(page?second:first)+' <div>货号：086013</div> 现货预售混合 预览 复制链接</td></tr>';
 document.querySelector('#next').disabled=page===1 || scenario==='empty';
 document.querySelector('#prev').disabled=page===0;
}
document.querySelector('#reset').onclick=()=>{document.querySelector('input').value='';page=0;render()};
document.querySelector('#next').onclick=()=>{page++;render()};
render();
</script>`;
(async()=>{
  const browser=await chromium.launch({headless:true,executablePath:process.argv[3]});
  try {
    const ctx=await browser.newContext({serviceWorkers:'block'});
    await ctx.route('**/*',route=>route.request().url()===entry
      ?route.fulfill({contentType:'text/html;charset=utf-8',body:html}):route.abort());
    const page=await ctx.newPage();
    await page.goto(entry);
    process.stdout.write('ready\n');
    for await (const line of readline.createInterface({input:process.stdin,terminal:false})) {
      const req=JSON.parse(line);
      if (req.finish) break;
      try {
        const value=req.op==='url'?page.url():req.op==='writeCount'?0:
          await page.evaluate('('+req.script+')('+JSON.stringify(req.args)+')');
        process.stdout.write(JSON.stringify({value})+'\n');
      } catch(e) {process.stdout.write(JSON.stringify({error:String(e)})+'\n');}
    }
  } finally {await browser.close();}
})().catch(e=>{console.error(e);process.exitCode=1});

