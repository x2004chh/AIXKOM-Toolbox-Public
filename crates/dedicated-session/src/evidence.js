kind=>{
 const visible=e=>e.getClientRects().length&&getComputedStyle(e).visibility!=='hidden';
 const controls=[...document.querySelectorAll('a,button,[role=tab],[role=button],input')].filter(visible);
 const names=controls.map(e=>(e.innerText||e.getAttribute('aria-label')||'').trim());
 const body=(document.body?.innerText||'').slice(0,24000);
 const login=names.some(s=>['扫码登录','验证码登录','登录抖店','获取验证码','登录/注册'].includes(s))
    ||controls.some(e=>e.tagName==='INPUT' && e.type==='password');
 const denied=/暂无权限访问当前|您暂无该页面访问权限|无权访问该页面|当前账号无访问权限/.test(body);
 const accounts=[...new Set(controls.filter(e=>e.tagName==='A').map(e=>{
   try {const u=new URL(e.href);return u.origin==='https://qianchuan.jinritemai.com'&&
     ['/overall-prom','/create-ad/overall-product'].includes(u.pathname)?u.searchParams.get('aavid'):null}catch{return null}
 }).filter(x=>x&&/^[1-9]\d{5,19}$/.test(x)))];
 const sell=controls.some(e=>/^(?:rc-tabs-\d+-tab-onSale)$/.test(e.id) ||
      /^(售卖中|出售中)(?:(?:[（(][\d,]+[）)])|[\d,]+)?$/.test((e.innerText||e.getAttribute('aria-label')||'').replace(/\s/g,'')));
 const search=controls.some(e=>e.tagName==='INPUT'&&/商品名称|商品\s*ID/i.test(e.placeholder||''));
 const shop=sell&&(search||body.includes('商品管理'));
 const chooseShop=!shop&&(/请选择(?:您要进入的|要进入的|当前)?店铺|请先选择店铺|选择店铺登录/.test(body)||
     (names.includes('选择店铺')&&names.includes('进入店铺')));
 const chooseAccount=!body.includes('商品视图')&&(/请选择(?:要进入的|推广|广告)?账户|选择广告账户/.test(body));
 const dashboard=body.includes('千川乘方')&&body.includes('千川可用余额')&&body.includes('千川日预算')&&
      /(?:^|\n)直播(?:\n|$)/.test(body)&&/(?:^|\n)商品(?:\n|$)/.test(body)&&/新建乘方(?:直播|商品)/.test(body);
 const qc=dashboard||(body.includes('商品视图')&&body.includes('计划视图'))||
      (body.includes('选择要投放的商品')&&body.includes('商品乘方'));
 return {login,denied,chooseShop,chooseAccount,accounts,business:kind==='catalog'?shop:qc}
}
