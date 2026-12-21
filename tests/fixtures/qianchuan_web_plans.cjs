// Offline Chromium fixture. Every document and subresource request is intercepted.
const { chromium } = require(process.argv[2]);
const readline = require('node:readline');
const addr = 'https://qianchuan.jinritemai.com/overall-prom?aavid=88888888';
const config = process.argv[4] || '';
const pageHtml = '<meta charset=utf-8><main></main><script>' + function fixture(config) {
  const state={mode:'商品视图',page:1,detail:'',tab:'日志',filtered:''};
  let selfSelected=false;
  const products=['3911111111111111111','3922222222222222222'];
  const plans=['88111111','88222222'];
  const authors=['samplealpha1','demo002'];
  const main=document.querySelector('main');
  const tab=(label,selected,action)=>'<button role="tab" aria-selected="'+selected+'" data-go="'+action+'">'+label+'</button>';
  function render() {
    const i=state.page-1;
    const isPlans=state.mode==='计划视图';
    let html='<nav role="tablist">'+tab('直播',false,'')+tab('商品',true,'')+'</nav>'+
      '<nav role="tablist">'+['商品视图','计划视图'].map(v=>tab(v,v===state.mode,v)).join('')+'</nav>'+
      '<input placeholder="输入'+(isPlans?'计划':'商品')+'名称/ID后回车搜索" value="'+(config==='filtered'?'其他':'')+'">'+
      '<input placeholder="开始日期" value="2026-11-01"><input placeholder="结束日期" value="2026-11-30">'+
      '<span>筛选投放状态</span><button>更多筛选</button>';
    if(config==='official_roster' && isPlans){
      if(!selfSelected)html=html.replace(/<input placeholder="输入计划名称[^>]*>/,'');
      html+='<div><button data-go="self"><span>商品自选</span></button><button>全店托管</button></div>';
    }
    if(isPlans && ['product_filter','no_filter_receipt'].includes(config)){
      html+='<section><input id="productFilter" placeholder="请输入商品ID" value="'+state.filtered+'">'+
            '<button data-go="filter">查询</button></section>';
    }
    if(isPlans) {
      if (config==='duplicate' && i===1) plans[1]=plans[0];
      if(state.filtered && state.filtered!==products[0]){
        html+='<table><thead><tr><th>计划信息</th><th>计划状态</th></tr></thead><tbody><tr><td>暂无计划</td></tr></tbody></table><span>共 0 条计划</span>';
      }else html+='<table><thead><tr><th>计划信息</th><th>计划状态</th><th>操作</th></tr></thead><tbody><tr>'+
        '<td>计划'+i+' ID：'+plans[i]+' 1 商品 1 抖音号 素材</td><td>'+(i?'已暂停':'投放中')+
        '</td><td><button data-go="open">日志</button><button data-go="write">发布计划</button></td></tr></tbody></table><span>共 2 条计划</span>';
    } else {
      html+='<table><thead><tr><th>商品信息</th><th>商品状态</th></tr></thead><tbody><tr><td>商品'+i+
        ' <span title="'+products[i]+'">ID：'+products[i].slice(0,6)+'…</span> 价格 100 计划 1 抖音号 1</td>'+
        '<td>投放中</td></tr></tbody></table><span>共 2 个</span>';
    }
    if(!state.filtered || state.filtered===products[0])html+='<ul class="ant-pagination"><li class="ant-pagination-prev" aria-disabled="'+(i===0)+'" title="上一页"></li>'+
      '<li data-go="first">1</li><li>2</li><li class="ant-pagination-next" title="下一页" data-go="next" aria-disabled="'+(i===1)+'">下一页</li></ul>';
    if(state.detail) {
      html+='<div role="dialog"><span>ID：'+state.detail+'</span><button aria-label="关闭" data-go="close">×</button>'+
        '<div role="tablist">'+['日志','商品','抖音号'].map(t=>tab(t,t===state.tab,'tab'+t)).join('')+'</div>';
      const goods=state.tab==='商品';
      if(['official_roster','split_portal'].includes(config) && state.tab==='抖音号'){
        html+='<table><thead><tr><th>抖音号</th><th>操作</th><th>在投商品信息</th><th>整体消耗</th></tr>'+
          '<tr><th>共1个抖音号</th><th></th><th></th><th>0.00</th></tr></thead><tbody>'+
          '<tr><td>作者 ID：'+authors[i]+'</td><td>编辑 删除</td><td>商品 ID：'+products[0]+'</td><td>0</td></tr>'+
          '<tr><td>无抖音号（仅含商城流量）</td><td>编辑 删除</td><td>-</td><td>0</td></tr></tbody></table>';
      }else if(state.tab!=='日志') html+='<table><thead><tr><th>'+(goods?'商品信息':'抖音号信息')+'</th>'+
        (config==='financial'?'<th>消耗</th>':'')+'</tr></thead><tbody><tr><td>'+
        (goods?'商品 ID：'+products[0]:'作者 ID：'+authors[i])+'</td>'+(config==='financial'?'<td>11</td>':'')+'</tr></tbody></table>';
      html+='</div>';
    }
    main.innerHTML=html;
    if(config==='split_portal'){
      for(const table of [...main.querySelectorAll('table')]){
        const inDrawer=table.closest('[role=dialog]');
        const group=document.createElement('div');
        group.className=inDrawer?'main-vmok-plugin-table__container':'aurora-qc-table-container';
        const head=document.createElement('table');
        head.appendChild(table.tHead);
        table.replaceWith(group);
        group.append(head,table);
      }
      const drawer=main.querySelector('[role=dialog]');
      if(drawer){
        const active=drawer.querySelector('[role=tab][aria-selected=true]');
        active.setAttribute('aria-controls','current-detail');
        const panel=document.createElement('div');panel.id='current-detail';panel.setAttribute('role','tabpanel');drawer.prepend(panel);
        const close=drawer.querySelector('[data-go=close]');close.removeAttribute('aria-label');close.innerHTML='<iconpark-icon name="oc-icon-close"></iconpark-icon>';
      }
    }
  }
  main.addEventListener('click',e=>{
    const op=e.target.closest('[data-go]')?.dataset.go;
    if(!op)return;
    if(op==='write'){window.writeCount++;return}
    if(op==='self'){selfSelected=true;window.selfSelected=true;}
    if(op==='next')state.page=2;
    if(op==='first')state.page=1;
    if(op==='filter'){state.filtered=document.querySelector('#productFilter').value;state.page=1;window.filters.push(state.filtered)}
    if(op.endsWith('视图'))state.mode=op;
    if(op==='open'){state.detail=plans[state.page-1];state.tab='日志'}
    if(op==='close')state.detail='';
    if(op.startsWith('tab'))state.tab=op.slice(3);
    const url=new URL(location.href);
    if(config==='official_roster')url.hash='?overallPromViewTab='+(state.mode==='计划视图'?'plan':'product')+'&adStatusFilterType=0';
    if(config==='product_filter' && state.filtered)url.searchParams.set('productId',state.filtered);
    else url.searchParams.delete('productId');
    state.detail?url.searchParams.set('adId',state.detail):url.searchParams.delete('adId');
    history.replaceState(null,'',url);
    render();
  });
  window.writeCount=0;
  window.filters=[];
  main.addEventListener('input',e=>{
    if(e.target.placeholder?.includes('计划名称') && e.target.value)window.writeCount++;
  });
  render();
}.toString().replace(/^function fixture/,'(function fixture') + ')('+JSON.stringify(config)+');</script>';

(async()=>{
  const browser=await chromium.launch({headless:true,executablePath:process.argv[3]});
  const context=await browser.newContext({serviceWorkers:'block'});
  await context.route('**/*',route=>route.request().url()===addr
    ? route.fulfill({contentType:'text/html; charset=utf-8',body:pageHtml}):route.abort());
  const page=await context.newPage();
  await page.goto(addr);
  if (config==='roi-fixture') await page.evaluate('('+require('node:fs').readFileSync(require('node:path').join(__dirname,'qianchuan_roi_fixture.js'),'utf8')+')()');
  process.stdout.write('ready\n');
  for await (const line of readline.createInterface({input:process.stdin,terminal:false})){
    try{
      const req=JSON.parse(line);
      if(req.finish)break;
      let value;
      if(req.op==='url')value=page.url();
      else if(req.op==='writeCount')value=await page.evaluate(()=>window.writeCount);
      else value=await page.evaluate('('+req.script+')('+JSON.stringify(req.args)+')');
      process.stdout.write(JSON.stringify({value})+'\n');
    }catch(e){process.stdout.write(JSON.stringify({error:String(e)})+'\n');}
  }
  await browser.close();
})().catch(e=>{console.error(e);process.exitCode=1});
