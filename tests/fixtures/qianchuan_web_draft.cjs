// Isolated form with two authorized authors. Remote requests are always intercepted.
const {chromium}=require(process.argv[2]),readline=require('node:readline');
const entry='https://qianchuan.jinritemai.com/create-ad/overall-product?aavid=88888888';
const nativeSettings=process.argv[4]==='native-settings';
// Matching structural evidence from the official form, without merchant data or CSS hashes.
const switchButton=id=>'<button id="'+id+'" type="button" role="switch" aria-checked="true"></button>';
const nativeOptions='<nav><a href="#creative">素材创意</a><a href="#benefits">增值权益</a></nav>'+
 '<div id="creative"><header><div><h2>素材创意</h2><span>丰富素材供给，提升跑量</span></div></header>'+
 '<div><div>必选 智能优选素材</div><div><div><div><div id="creative-option">'+
 '<span><span>'+switchButton('creative-switch')+'</span></span><span>AIGC动态创意</span><div>已启用AIGC动态创意</div>'+
 '</div></div></div></div></div></div>'+
 '<section id="benefits"><div><div><span>增值权益</span><span>乘方专属权益升级</span></div></div>'+
 '<div><div><div id="benefit-option"><div><span>'+switchButton('benefit-switch')+'</span></div>'+
 '<div><span>智能优惠券</span></div><div>已启用，享平台额外补贴</div></div></div></div></section>';
const html='<!doctype html><meta charset="utf-8"><title>商品乘方</title>'+
 '<h2>选择要投放的商品</h2><p>已添加：1/30</p>'+
 '<table><tr><td>合成商品 ID：3911111111111111111</td><td>共 0 条自选素材 0 条标题 <button>添加自选素材</button></td>'+
 '<td><button id="open">管理抖音号</button></td></tr></table>'+
 '<section role="dialog" id="picker" hidden><h3>为商品添加抖音号</h3><input placeholder="请输入抖音号名称或ID搜索">'+
 '<table><tr><th>抖音号</th><th>授权</th></tr>'+
 ['first','second'].map((v,i)=>'<tr><td><input type="checkbox" '+(!i?'checked':'')+'><div>店铺'+i+'</div><div>ID: '+v+'</div></td><td><div>授权生效</div><div>可投商城</div></td></tr>').join('')+
 '</table><p id="count">当前商品已选：1/30</p><p>共 2 条记录</p><button id="accept">确定</button><button id="cancel">取消</button></section>'+
 '<input aria-label="投放日预算" value="5"><input aria-label="综合营销ROI目标" value="1">'+
 '<input aria-label="计划名称" value="">'+
 ['联盟合作达人自动投','开启智能防停投','含达人佣金出价','AIGC动态创意','智能优惠券'].filter(x=>
   !(process.argv[4]==='missing' && x==='智能优惠券') && !(nativeSettings && ['AIGC动态创意','智能优惠券'].includes(x)))
   .map(x=>'<label><input type="checkbox" checked>'+x+'</label>').join('')+(nativeSettings?nativeOptions:'')+
 '<p>必选</p><p>智能优选素材</p><label><input name="timing" type="radio" checked>从今日起长期投放</label>'+
 '<label><input name="timing" type="radio">设置开始和结束日期</label>'+
 '<button id="publish">发布计划</button><button id="wrong">保存修改</button><section id="ok" role="dialog" hidden>'+
 '<div>计划创建成功</div><div>商品 ID：3911111111111111111</div><div>计划名称：08601 26.11.30</div><div>计划 ID：88000088</div></section>'+
 '<script>window.writeCount=0;window.submissions=0;window.switchClicks=[];wrong.onclick=()=>window.writeCount++;'+
 'for(const sw of document.querySelectorAll("[role=switch]"))sw.onclick=()=>{window.switchClicks.push(sw.id);sw.setAttribute("aria-checked",String(sw.getAttribute("aria-checked")!=="true"))};'+
 'publish.onclick=()=>{window.submissions++;ok.hidden=false};openPicker=document.querySelector("#open");'+
 'openPicker.onclick=()=>picker.hidden=false;accept.onclick=cancel.onclick=()=>picker.hidden=true;'+
 'picker.onchange=()=>count.textContent="当前商品已选："+picker.querySelectorAll("input[type=checkbox]:checked").length+"/30";</script>';
(async()=>{
 const browser=await chromium.launch({headless:true,executablePath:process.argv[3]});
 try{
   const ctx=await browser.newContext({serviceWorkers:'block'});
   await ctx.route('**/*',r=>r.request().url()===entry?r.fulfill({contentType:'text/html;charset=utf-8',body:html}):r.abort());
   const page=await ctx.newPage();await page.goto(entry);process.stdout.write('ready\n');
   for await(const line of readline.createInterface({input:process.stdin,terminal:false})){
     const r=JSON.parse(line);if(r.finish)break;
     try{
       let value;
       if(r.op==='url')value=page.url();
       else if(r.op==='writeCount')value=await page.evaluate(()=>window.writeCount);
       else value=await page.evaluate('('+r.script+')('+JSON.stringify(r.args)+')');
       process.stdout.write(JSON.stringify({value})+'\n');
     }catch(e){process.stdout.write(JSON.stringify({error:String(e)})+'\n')}
   }
 }finally{await browser.close()}
})().catch(e=>{console.error(e);process.exitCode=1});
