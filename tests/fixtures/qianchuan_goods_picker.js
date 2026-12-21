// Loaded into an isolated fixture with all requests intercepted.
a=>{
  const pid=a.pid||'2000000000000004012',other='2000000000000004113';
  const scoped=a.mode.startsWith('official_empty_');
  const typed=a.mode==='typed'||a.mode==='generic';
  const input=typed
    ? '<select id="fieldType"><option>商品名称</option><option>商品ID</option></select><input id="query" placeholder="'+(a.mode==='generic'?'请输入关键词':'请输入商品名称')+'">'
    : '<input id="query" placeholder="请输入商品名称/ID搜索">';
  document.body.innerHTML='<h2>选择要投放的商品</h2><p id="added">已添加：0/30</p><button id="add">添加商品</button>'+
    '<section id="goods" class="oc-drawer-body-wrap" role="dialog" hidden>'+input+
    '<label class="ovui-checkbox ovui-checkbox--checked"><input id="filterSwitch" type="checkbox" checked>'+(scoped?'只看可投商品':'可投商品')+'</label>'+
    (scoped?'<label><input type="checkbox">只看跑量优选商品</label>':'')+
    '<div class="oc-loading loading-image"><div id="catalog"><div>首次上架时间</div><div id="items"></div></div>'+
    '<p id="total">共 1 条记录</p><div id="spinner"></div></div><p id="chosen">已选 0/30：</p><button id="next">下一步</button></section>'+
    '<table id="main" hidden><tr><td>测试商品 ID：'+pid+'</td><td><button>添加自选素材</button></td></tr></table>'+
    '<section id="actors" role="dialog" hidden><h3>为商品添加抖音号</h3><input placeholder="请输入抖音号名称或ID搜索"><table>'+
    ['samplealpha1','demo002'].map((h,i)=>'<tr><td><input type="checkbox"><div>店铺号'+i+'</div><div>ID: '+h+'</div></td><td><div>授权生效</div><div>可投商城</div></td></tr>').join('')+
    '</table><p>当前商品已选：0/30</p><p>共 2 条记录</p></section><button id="forbidden">发布计划</button>';
  const by=id=>document.getElementById(id),items=by('items'),query=by('query');
  window.writeCount=0;window.selectedProducts=[];window.selectedAtTotal=[];window.searches=[];
  window.filterChanges=[];
  by('forbidden').onclick=()=>window.writeCount++;
  by('filterSwitch').onchange=()=>window.writeCount++;
  by('actors').addEventListener('change',()=>window.writeCount++);
  const record=(id,disabled=false)=>a.mode.startsWith('official')?
    '<div class="card-container"><div class="card-product-item record"><div class="product-column"><div class="product-info">'+
    '<div class="radio"><label class="ovui-checkbox ovui-checkbox--md"><div class="ovui-checkbox__wrapper">'+
    '<input class="ovui-checkbox__input" type="checkbox" '+(disabled?'disabled':'')+'></div></label></div>'+
    '<div class="oc-image oc-image-square product-image"></div><div class="info"><div class="product-name">'+
    (a.mode==='official_wrong'?'测试商品 ID：'+pid:'测试商品')+'</div><div class="product-id"><span class="oc-typography">'+
    '<span class="oc-typography-value-int">ID：'+id+'</span></span></div><div class="product-price">价格 89.9 元</div></div></div></div>'+
    '<div class="product-column">'+(disabled?'商品不可投放':'服装')+'</div><div class="product-column wrap">2026-11-29</div></div></div>':
    '<div class="record" role="listitem"><div><input type="checkbox" '+(disabled?'disabled':'')+'></div>'+
    '<div><p>测试商品</p><div><span>ID：</span><span>'+id+'</span></div></div><div>'+(disabled?'商品不可投放':'售卖中')+'</div></div>';
  const draw=records=>{
    items.innerHTML=records.join('')||'<div>暂无数据</div>';
    by('total').textContent='共 '+records.length+' 条记录';
    for(const check of items.querySelectorAll('input[type=checkbox]')){
      check.onchange=()=>{
        const text=check.closest('.record').innerText;
        const id=text.match(/ID：\s*([0-9]+)/)[1];
        window.selectedProducts.push(id);
        window.selectedAtTotal.push(by('total').textContent);
        by('chosen').textContent=check.checked?'已选 1/30：':'已选 0/30：';
      };
    }
  };
  const emptyOfficial=()=>{
    draw([]);items.innerHTML='<div class="recommend-product-empty-container"><div class="oc-msg oc-msg-default empty-content">'+
      '暂无可选择的商品，可点击查看全部可投商品</div></div>';
  };
  if(scoped)emptyOfficial();else draw(a.mode==='stale_empty'?[]:[record(other)]);
  by('add').onclick=()=>by('goods').hidden=false;
  const trigger=()=>{
    if(query.value!==pid || (typed && by('fieldType').value!=='商品ID') || a.mode==='stale_empty')return;
    window.searches.push(query.value);
    if(scoped){
      const eligibleOnly=by('filterSwitch').checked;
      if(a.mode==='official_empty_stale'||(!eligibleOnly&&a.mode==='official_empty_stale_all'))return;
      by('spinner').innerHTML='<div class="loading-content"><div class="oc-loading-inline"><div class="oc-loading-icon">…</div></div></div>';
      if(a.mode==='official_empty_loading')return;
      setTimeout(()=>{
        if(!items.isConnected)return;
        by('spinner').innerHTML='';
        if(eligibleOnly||a.mode==='official_empty_all')emptyOfficial();
        else if(a.mode.includes('notice_')){
          const id=a.mode.endsWith('wrong_id')?pid.slice(0,-1)+(pid.endsWith('1')?'2':'1'):pid;
          const reason=a.mode.endsWith('temporary')?'查询繁忙，请稍后重试':'商品为非卖品，暂不支持投放';
          const lines=a.noticeLines || [reason];
          const panel='<div class="list-empty-update list-empty-update-qianchuan"><div class="empty-content">'+
            '<div>未找到商品(ID：'+id+')，原因如下：</div>'+lines.map(line=>'<div>'+line+'</div>').join('')+'</div></div>';
          draw([]);items.innerHTML=a.mode.endsWith('foreign')?'<div class="card-product-item"><div class="product-name">'+panel+'</div></div>':panel;
        }
        else draw([record(pid,a.mode==='official_empty_denied')]);
      },230);
      return;
    }
    if(a.mode==='official_reset'&&window.resetCount!==1){
      window.resetCount=1;setTimeout(()=>{query.value='';draw([record(other)])},40);return;
    }
    if(a.mode==='official_global'){
      const err=document.createElement('div');err.setAttribute('role','alert');err.textContent='千川服务繁忙，请稍后重试';by('goods').append(err);return;
    }
    if(a.mode.startsWith('official_scope_')){
      const outcome=a.mode.slice('official_scope_'.length);
      if(outcome==='reopen'&&window.searches.length===2){draw([record(pid)]);return}
      setTimeout(()=>{
        if(!items.isConnected)return;
        if(outcome==='bound'){by('added').textContent='商品数量更新中';return}
        if(outcome==='other_product'){by('added').textContent='已添加：1/30';return}
        by('goods').hidden=true;
        if(outcome==='owner')history.replaceState(null,'','?aavid=77777777');
        if(outcome==='modal')by('goods').insertAdjacentHTML('afterend','<section role="alertdialog">请重新登录</section>');
        if(outcome==='page')document.querySelector('h2').textContent='广告账户登录';
      },180);
      return;
    }
    if(a.mode==='official'||a.mode==='official_slow'){
      // Real merchant drawer: zero, then the old unfiltered index, then one exact card.
      draw([]);
      setTimeout(()=>{draw([record(pid),record(other)]);by('total').textContent='共 146 条记录'},150);
      setTimeout(()=>draw([record(pid)]),a.mode==='official_slow'?a.delay:800);
      return;
    }
    items.setAttribute('aria-busy','true');
    setTimeout(()=>{
      items.removeAttribute('aria-busy');
      if(a.mode==='empty')draw([]);
      else if(a.mode==='wrong'||a.mode==='official_wrong')draw([record(other)]);
      else if(a.mode==='ambiguous'||a.mode==='official_duplicate')draw([record(pid),record(pid)]);
      else if(a.mode==='denied'||a.mode==='official_denied')draw([record(pid,true)]);
      else {draw([record(pid)]);if(a.mode==='official_no_box')items.querySelector('input').remove()}
    },a.delay||80);
  };
  if(typed){
    by('fieldType').onchange=()=>query.placeholder=by('fieldType').value==='商品ID'?'请输入商品ID':'请输入商品名称';
    query.onkeydown=e=>{if(e.key==='Enter')trigger()};
  }else query.oninput=trigger;
  if(scoped)by('filterSwitch').onchange=()=>{window.filterChanges.push(by('filterSwitch').checked);trigger()};
  by('next').onclick=()=>{
    if(window.selectedProducts.join(',')!==pid){window.writeCount++;return}
    by('goods').hidden=true;by('added').textContent='已添加：1/30';by('main').hidden=false;by('actors').hidden=false;
  };
  return true;
}
