scenario => {
  const owner='88888888';
  const plans=scenario.endsWith('-69')?Array.from({length:69},(_,i)=>String(88111111+i)):['88111111','88222222'];
  const products=plans.map((p,i)=>i===0 || (i===1 && scenario.startsWith('split-'))?'3911111111111111111':'3922222222222222222');
  const handles=plans.map((p,i)=>i%2?'demo002':'samplealpha1');
  const main=document.createElement('main');document.querySelector('main').replaceWith(main);
  let mode='计划',open=false,filter='',listed=plans,loading=false,drawer='',tab='抖音号',metricsChanged=false;
  const nested=['nested-overlay','transient-nested','shared-nested','racing-nested'].includes(scenario);
  window.filterQueries=[];window.visitedDrawers=[];window.overlap=false;
  function url() {
    const addr=new URL('https://qianchuan.jinritemai.com/overall-prom?aavid='+owner);
    const hash=new URLSearchParams({overallPromViewTab:'plan',adStatusFilterType:'0',customFilterType:'-1',searchOption:mode==='计划'?'1':'3'});
    if(scenario==='foreign-account' && filter)addr.searchParams.set('aavid','77777777');
    if(filter)hash.set('searchValue',scenario==='wrong-receipt'?products[1]:filter);
    addr.hash='?'+hash.toString();
    if(drawer)addr.searchParams.set('adId',drawer);
    history.replaceState(null,'',addr);
  }
  function render() {
    const current=plans.indexOf(drawer);
    const nav=names=>'<nav role="tablist">'+names.map(([n,active])=>'<button role="tab" aria-selected="'+active+'">'+n+'</button>').join('')+'</nav>';
    main.innerHTML=nav([['商品',true],['直播',false]])+nav([['商品视图',false],['计划视图',true]])+
      '<div class="aurora-qc-promotion-more-filter-select-input-wrap"><div>'+
      '<input readonly role="combobox" aria-expanded="'+open+'" aria-controls="kinds"></div>'+
      '<input id="term" placeholder="输入'+mode+'名称/ID后回车搜索" value="'+filter+'"></div>'+
      (open?'<div class="aurora-qc-select-dropdown"><div id="kinds" role="listbox"></div>'+
        ['商品','抖音号','计划'].map(n=>'<div data-mode="'+n+'" class="aurora-qc-select-item aurora-qc-select-item-option"><span class="aurora-qc-select-item-option-content">'+n+'</span></div>').join('')+'</div>':'')+
      '<input placeholder="开始日期" value="'+(scenario==='scope' && filter?'2026-11-22':'2026-11-01')+'">'+
      '<input placeholder="结束日期" value="2026-11-30"><span>筛选投放状态</span><button>更多筛选</button>'+
      '<div id="kpis"></div><div class="tableContainer-fixture"><div class="aurora-qc-spin-nested-loading"><div class="aurora-qc-spin-container">'+
      '<section id="results"><div class="aurora-qc-table-container"'+(loading?' aria-busy="true"':'')+'><table><thead><tr><th>计划信息</th><th>计划状态</th><th>操作</th></tr></thead><tbody>'+
      (listed.length?listed.map(p=>'<tr><td>测试 ID：'+p+' 1 商品 1 抖音号 素材</td><td>'+(metricsChanged?'已暂停':'投放中')+'</td><td><button data-open="'+p+'">日志</button></td></tr>').join(''):
      '<tr><td>共0条计划</td><td>-</td><td>0</td></tr>')+'</tbody></table></div><span>共 '+listed.length+' 条计划</span></section></div></div></div>'+
      (drawer?'<div role="dialog"><span>ID：'+drawer+'</span><button aria-label="关闭">关闭</button>'+
      nav(['日志','商品','抖音号'].map(n=>[n,n===tab]))+'<table><thead><tr><th>'+ (tab==='商品'?'商品信息':'抖音号信息')+
      '</th></tr></thead><tbody><tr><td>'+(tab==='商品'?'商品 ID：'+products[current]:'作者 ID：'+handles[current])+'</td></tr></tbody></table></div>':'');
    if(nested){
      const inner=main.querySelector('.tableContainer-fixture');
      const outer=document.createElement('div');outer.className='tableContainer-fixture';
      inner.replaceWith(outer);outer.append(inner);
      if(scenario==='shared-nested'){
        const other=document.createElement('div');other.className='tableContainer-other';outer.append(other);
      }
    }
  }
  function search(pid) {
    if(mode!=='商品'){window.writeCount++;return;}
    window.filterQueries.push(pid);filter=pid;url();
    if(!pid){
      if(scenario==='slow-restore'){
        setTimeout(()=>{metricsChanged=true;listed=plans;loading=false;render();},4400);
      }else{listed=plans;loading=false;render();}
      return;
    }
    if(nested || ['outer-overlay','transient-overlay','other-overlay'].includes(scenario)){
      const outer=main.querySelector(scenario==='other-overlay'?'#kpis':'.tableContainer-fixture');
      if(main.querySelector('#initial-loader'))window.overlap=true;
      const loadingNode=document.createElement('div');loadingNode.className='loadingOverlay-fixture';
      loadingNode.textContent='加载中';outer.appendChild(loadingNode);
      if(scenario==='transient-overlay' || scenario==='transient-nested')loadingNode.remove();
      setTimeout(()=>{loadingNode.remove();listed=plans.filter((_,i)=>products[i]===pid);render();},170);
      return;
    }
    if(scenario==='stale-zero'){listed=[];render();return;}
    if(scenario==='no-response' || (scenario==='lag-empty' && pid===products[0]))return;
    loading=true;render();
    setTimeout(()=>{
      listed=scenario==='unfiltered-69'?plans:scenario==='wrong-members'?[plans[1]]:plans.filter((_,i)=>products[i]===pid);
      loading=false;render();
    },scenario==='lag'?850:75);
  }
  main.addEventListener('keydown',event=>{if(event.key==='Enter' && event.target.id==='term')search(event.target.value);});
  const openMenu=event=>{
    if(event.target.closest('[role=combobox]') && !open){open=true;render();}
  };
  main.addEventListener('mousedown',openMenu);
  main.addEventListener('click',event=>{
    if(event.target.closest('[role=combobox]')){openMenu(event);return;}
    const option=event.target.closest('[data-mode]');
    if(option){
      mode=option.textContent;open=false;url();render();
      if(['outer-overlay','nested-overlay'].includes(scenario) && mode==='商品'){
        const pre=document.createElement('div');pre.className='loadingOverlay-fixture';pre.id='initial-loader';pre.textContent='加载中';
        main.querySelector('.tableContainer-fixture').appendChild(pre);setTimeout(()=>pre.remove(),700);
      }
      return;
    }
    if(event.target.dataset.open){drawer=event.target.dataset.open;tab='日志';window.visitedDrawers.push(drawer);url();render();return;}
    if(event.target.closest('[role=dialog]')){
      if(event.target.getAttribute('aria-label')==='关闭'){drawer='';url();render();}
      else if(event.target.getAttribute('role')==='tab'){tab=event.target.textContent;render();}
    }
  });
  window.restoreFixture=entry=>{
    if(new URL(entry).searchParams.get('aavid')!==owner || new URL(entry).hash)throw Error('恢复的账户或入口不正确');
    mode='计划';filter='';loading=false;open=false;listed=plans;drawer='';url();render();return true;
  };
  url();render();return true;
}
