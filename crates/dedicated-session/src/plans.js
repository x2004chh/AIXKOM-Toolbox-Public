a => {
  const clean = x => String(x || '').replace(/\s+/g,' ').trim();
  const text = el => clean(el && el.innerText);
  const name = el => clean(el && (el.getAttribute('aria-label') || el.innerText || el.getAttribute('title')));
  const visible = el => !!el.getClientRects().length && !el.closest('[hidden],[aria-hidden="true"]') &&
                        getComputedStyle(el).visibility !== 'hidden';
  const all = (root,sel) => Array.from(root.querySelectorAll(sel)).filter(visible);
  const one = items => items.length===1 ? items[0] : null;
  const unique = items => [...new Set(items)];
  const off = el => !el || el.disabled || el.getAttribute('aria-disabled')==='true' ||
                    !!el.closest('[disabled],.ant-pagination-disabled,[aria-disabled="true"]');
  const click = el => {
    if (off(el)) return {error:'官方页面的只读入口无法唯一识别或暂不可用。'};
    el.click(); return {done:true};
  };
  const current = new URL(location.href), q=current.searchParams;
  const state=new URLSearchParams(current.hash.slice(2));
  const knownView=!current.hash || a.lookup && current.hash.startsWith('#?') &&
    state.getAll('overallPromViewTab').length===1 && ['plan','product'].includes(state.get('overallPromViewTab')) &&
    ![...state.keys()].some(k=>/^(aavid|advertiser_?id|ad_?id|plan_?id|promotion_?id)$/i.test(k));
  if (current.origin!=='https://qianchuan.jinritemai.com' || current.pathname.replace(/\/$/,'')!=='/overall-prom' ||
      !knownView || q.getAll('aavid').length!==1 || q.get('aavid')!==a.owner)
    return {error:'当前官方页的广告账户或投放管理地址与预期不一致。'};
  if(a.lookup){
    const alerts=all(document,'[role=alert],[role=alertdialog],.ovui-message--error,.aurora-qc-message-notice-error,.oc-msg-error')
      .filter(e=>!e.closest('table,[role=table],[role=grid]')).map(text);
    if(all(document,'input[type=password],input[autocomplete=one-time-code]').length ||
       alerts.some(s=>/^(?:登录已过期|登录已失效|请重新登录)(?:[，。！! ]|$)/.test(s)))
      return {session_error:'login_required',error:'计划视图要求重新登录。'};
    const problem=alerts.find(s=>/^(?:(?:千川|服务器)?(?:网络异常|网络错误|服务繁忙|系统繁忙|请求过于频繁|请求频繁|访问过于频繁|当前(?:账[号户])?无权限))(?:[，。！!：: ]|$)/.test(s));
    if(problem)return {session_error:'plan_service_error',error:'千川计划列表提示：'+problem.slice(0,100)};
  }
  const layers=all(document,'[role="dialog"],dialog[open]');
  const ad=q.getAll('adId');
  const tabs=(root,label) => all(root,'[role="tab"]').filter(e=>name(e)===label);
  const active=el=>el && el.getAttribute('aria-selected')==='true';
  const master=(wanted,peer)=>one(tabs(document,wanted).filter(e=>{
    const group=e.closest('[role="tablist"]');
    return group && !group.closest('[role="dialog"],dialog') && tabs(group,peer).length===1;
  }));
  const top=master('商品','直播'), mode=master(a.mode,a.mode==='商品视图'?'计划视图':'商品视图');
  if (a.op==='select' && !layers.length && !ad.length) {
    if (!active(top)) return click(top);
    if (!active(mode)) return click(mode);
    if(a.lookup && a.mode==='计划视图' && !all(document,'input').some(e=>/计划名称(?:或|\/)ID/.test(e.placeholder||e.getAttribute('aria-label')||''))){
      const options=all(document,'label,button,[role="radio"],[role="tab"],span,div').filter(e=>
        !e.closest('table,[role="table"],[role="dialog"]') && text(e)==='商品自选' &&
        !Array.from(e.children).some(c=>text(c)==='商品自选'));
      const self=one(options);
      let parent=self?.parentElement;
      for(let depth=0; parent && depth<5;depth++,parent=parent.parentElement){
        if(text(parent).replace(/\s/g,'')==='商品自选全店托管')return click(self);
      }
    }
    return {selected:true};
  }
  if (!active(top) || !active(mode)) return {error:'尚未进入乘方的商品及所需视图。'};

  const cellSel='th,td,[role="columnheader"],[role="cell"],[role="gridcell"]';
  const rowSel='tr,[role="row"]', tableSel='table,[role="table"],[role="grid"]';
  const tables=(root)=>{
    const raw=all(root,tableSel);
    const owner=t=>t?.closest('.ant-table,.arco-table,.aurora-qc-table-container,.main-vmok-plugin-table__container')||t;
    const roots=unique(raw.map(owner));
    return roots.map(region=>{
      const rr=all(region,rowSel).filter(r=>owner(r.closest(tableSel))===region);
      const cells=r=>all(r,cellSel).filter(c=>c.closest(rowSel)===r);
      const hs=rr.map(cells).filter(cs=>cs.some(c=>c.matches('th,[role="columnheader"]')) &&
        !cs.some(c=>/^共\s*[\d,，]+\s*(?:个|条|件)/.test(text(c))));
      const data=rr.map(r=>({r,c:cells(r)})).filter(o=>o.c.length && o.c.every(c=>!c.matches('th,[role="columnheader"]')));
      return {region,headers:hs.length===1?hs[0].map(text):[],rows:data};
    });
  };

  const leaf=(root,sel,fn)=>all(root,sel).filter(n=>fn(n) && !Array.from(n.children).some(c=>visible(c)&&fn(c)));
  const empty=(root)=>leaf(root,'span,div,td,p',e=>/^(暂无数据|暂无计划|暂无商品|暂无抖音号|暂无记录)$/.test(text(e))).length>0;
  const pageControls=root=>{
    const groups=all(root,'.ant-pagination,.arco-pagination,nav[aria-label],ul,[role="navigation"]')
      .map(g=>{
        const arrows=(cls,labels)=>all(g,cls).concat(all(g,'li,button,a,[role="button"]').filter(e=>
          labels.includes(clean(e.getAttribute('title'))) || labels.includes(clean(e.getAttribute('aria-label')))));
        const minimal=nodes=>one(unique(nodes).filter(e=>!unique(nodes).some(n=>e!==n && n.contains(e))));
        return {g,prev:minimal(arrows('.ant-pagination-prev,.arco-pagination-item-previous',['上一页','Previous Page'])),
                next:minimal(arrows('.ant-pagination-next,.arco-pagination-item-next',['下一页','Next Page']))};
      }).filter(p=>p.prev && p.next);
    return one(groups.filter(p=>!groups.some(o=>o!==p && p.g.contains(o.g))));
  };
  const pager=p=>({prev:p ? !off(p.prev):null,next:p ? !off(p.next):null});
  const pageStep=(root,op)=>{
    const p=pageControls(root);
    if (!p) return {error:'无法唯一识别当前列表的分页控件。'};
    if (op==='next') return click(p.next);
    if (off(p.prev)) return {done:true};
    const first=one(all(p.g,'li,[role="listitem"],button').filter(e=>text(e)==='1' &&
      !Array.from(e.children).some(c=>c.matches('button') && text(c)==='1')));
    return click(first);
  };
  if (['detail','detail_tab','detail_next','close'].includes(a.op)) {
    const layer=one(layers);
    const expected='ID:'+a.plan;
    const identified=layer && ad.length===1 && ad[0]===a.plan && tabs(layer,'日志').length===1 &&
      leaf(layer,'span,div,p',e=>text(e).replace(/\s/g,'').replace('：',':')===expected).length>0;
    if (!identified) return {error:'官方明细没有回显同一广告账户和完整计划 ID。'};
    if (a.op==='close') {
      const candidates=all(layer,'button,[role="button"]').filter(e=>/^(关闭|Close)$/i.test(name(e)) ||
                     e.matches('.ant-drawer-close,.arco-drawer-close-icon,.aurora-qc-drawer-close') ||
                     !!e.querySelector('iconpark-icon[name="oc-icon-close"]'));
      if(candidates.length || !a.lookup)return click(one(candidates));
      const frame=layer.getBoundingClientRect();
      const corner=all(layer,'button,[role="button"]').filter(e=>{
        const r=e.getBoundingClientRect();
        return !name(e) && !e.closest('form') && !e.hasAttribute('aria-checked') && e.querySelector('svg') &&
          Math.abs(r.right-frame.left)<=2 && r.top-frame.top>=4 && r.top-frame.top<=50 &&
          r.width>=15 && r.width<=56 && Math.abs(r.height-r.width)<=2;
      });
      return click(one(corner));
    }
    if (!['商品','抖音号'].includes(a.label)) return {error:'未知明细标签。'};
    const chosen=one(tabs(layer,a.label));
    if (a.op==='detail_tab') return active(chosen)?{selected:true}:click(chosen);
    if (!active(chosen)) return {error:'明细标签未确认。'};
    const panel=chosen.getAttribute('aria-controls');
    let region=panel?document.getElementById(panel):layer;
    if (!region || !layer.contains(region) || !visible(region)) return {error:'明细面板尚未加载。'};
    const isGoods=a.label==='商品';
    const accepted=isGoods?['商品','商品信息','投放商品','商品名称','商品ID','商品名称/ID']:
      ['抖音号','抖音号信息','投放抖音号','抖音账号','抖音号名称','抖音号ID','抖音号名称/ID','账号信息','全部投放抖音号'];
    const matching=t=>t.headers.some(h=>accepted.includes(h.replace(/\s/g,'')));
    let candidates=tables(region).filter(matching);
    if(!candidates.length && a.lookup && region!==layer && !text(region) && !all(region,tableSel).length){
      // The official drawer mounts its current table beside an empty ARIA panel.
      candidates=tables(layer).filter(t=>t.region.matches('.main-vmok-plugin-table__container') &&
        !t.region.closest('[role=tabpanel]') && matching(t) && (isGoods ||
        ['抖音号','操作','在投商品信息'].every(h=>t.headers.includes(h))));
      if(candidates.length===1)region=candidates[0].region.closest('.main-vmok-plugin-oc-table-wrapper')||candidates[0].region;
    }
    const table=one(candidates);
    if (!table) return {error:'商品或抖音号明细缺少可唯一识别的表头。'};
    if (a.op==='detail_next') return pageStep(region,'next');
    const hist=table.headers.some(h=>/操作时间|操作内容/.test(h));
    const direct=isGoods?['计划商品','当前投放商品','已添加商品','商品管理','管理商品','投放商品']:
                         ['计划抖音号','当前投放抖音号','已选抖音号','已添加抖音号','管理抖音号','投放抖音号'];
    const roster=leaf(region,'h1,h2,h3,h4,th,span,div',e=>direct.includes(text(e))).length>0;
    const measures=table.headers.some(h=>/消耗|成交|展现|点击|转化|GMV|ROI/i.test(h));
    const dated=all(region,'input').some(e=>/日期|时间/.test(e.placeholder+' '+name(e)));
    const rows=table.rows.filter(o=>!o.c.some(c=>/^共\s*[\d,，]+\s*(?:个抖音号|件商品|条记录)$/.test(text(c))) &&
      !o.c.every(c=>/^(暂无数据|暂无商品|暂无抖音号|暂无记录)$/.test(text(c))));
    const vals=rows.map(o=>o.c.map(c=>text(c)));
    const shape=vals.every(r=>r.length===table.headers.length);
    const delivery=!isGoods && ['抖音号','操作','在投商品信息'].every(h=>table.headers.includes(h));
    return {headers:table.headers,rows:vals,empty:empty(region),shape_ok:shape && (!!rows.length||empty(region)),
            current:!hist && (roster || delivery || !measures && !dated),...pager(pageControls(region))};
  }
  if (layers.length || ad.length || [...q.keys()].some(k=>/^(ad_id|planid|plan_id|promotion_id)$/i.test(k)))
    return {error:'专用页面仍停留在明细，无法确认普通列表。请重新读取本次查询。'};
  const plans=a.mode==='计划视图';
  const info=plans?['计划信息','计划名称','计划名称/ID','计划']:['商品信息','商品','商品名称/ID'];
  const status=plans?['计划状态','投放状态','状态']:['商品状态','投放状态'];
  const table=one(tables(document).filter(t=>t.headers.some(h=>info.includes(h)) && t.headers.some(h=>status.includes(h))));
  if (!table) return {list_pending:true,error:'未找到同时列出信息与状态的官方列表，请确认已进入商品乘方。'};
  if(a.op!=='filter' && a.op!=='result_scope' && !(a.op==='set_filter' && a.require_idle) &&
     (table.region.closest('[aria-busy=true]') || all(table.region.parentElement,'.ant-spin-spinning,[aria-busy=true]').length))
    return {list_pending:true,error:'官方列表正在加载。'};

  const inputLabel=e=>clean(e.placeholder||e.getAttribute('aria-label')||e.title).replace(/\s/g,'');
  const productLabel=e=>/^(?:请?输入)?商品(?:名称(?:或|\/))?ID(?:后回车搜索)?$/i.test(inputLabel(e));
  const planLabel=e=>/^(?:请?输入)?计划名称(?:或|\/)ID(?:后回车搜索)?$/i.test(inputLabel(e));
  const wrap=plans && one(all(document,'.aurora-qc-promotion-more-filter-select-input-wrap').filter(w=>
    !w.closest('table,[role=table],[role=dialog]') && all(w,'input').some(e=>planLabel(e)||productLabel(e))));
  const combo=wrap && one(all(wrap,'[role=combobox]'));
  const field=wrap && one(all(wrap,'input').filter(e=>e!==combo && !e.readOnly && !off(e) && (planLabel(e)||productLabel(e))));
  const selector=combo && (combo.closest('[class$="-select-selector"],[class*="-select-selector "]') || combo);
  const selected=combo && unique([name(combo),text(selector),...all(wrap,'[class*="-selection-item"]').map(text)]
    .map(s=>s.replace(/\s/g,'')).filter(s=>['计划','商品','商品ID'].includes(s)));
  const kinds=state.getAll('searchOption');
  const typeMatches=(label,value)=>kinds.length?kinds.length===1 && kinds[0]===value &&
    (!selected?.length || selected.length===1 && selected[0]===label):selected?.length===1 && selected[0]===label;
  const searchMode=field && (planLabel(field) && typeMatches('计划','1')?'计划':
    productLabel(field) && (typeMatches('商品','3') || typeMatches('商品ID','3'))?'商品':'');
  const pf=plans && (wrap?(searchMode==='商品' && field):one(all(document,'input').filter(e=>!off(e) && !e.readOnly && productLabel(e))));
  const filterButton=el=>{
    for(let r=el?.parentElement;r && r!==document.body;r=r.parentElement){
      if(r.querySelector(tableSel) || all(r,'input').filter(n=>n!==combo).length!==1)break;
      const buttons=all(r,'button,[role=button]').filter(e=>['搜索','查询','应用筛选','确定筛选'].includes(name(e)));
      if(buttons.length)return one(buttons);
    }
    return null;
  };
  const productKeys=['productId','product_id','productIds','product_ids'];
  const searchValues=state.getAll('searchValue').filter(Boolean);
  const receipts=productKeys.flatMap(k=>[...q.getAll(k),...state.getAll(k)]).filter(Boolean);
  const officialReceipt=pid=>kinds.length===1 && kinds[0]==='3' && state.getAll('searchValue').length===1 && searchValues[0]===pid;
  const productApplied=pid=>{
    if(!pf || pf.value!==pid || !/^[1-9]\d{5,19}$/.test(pid))return false;
    if(searchValues.length || receipts.length){
      if(searchValues.length && !officialReceipt(pid))return false;
      return receipts.every(v=>v===pid);
    }
    return leaf(document,'span,div,li',e=>/^(已选筛选条件|当前筛选条件|已选条件)$/.test(text(e))).some(marker=>{
      const region=marker.parentElement;
      return region && !region.querySelector('input,table') &&
        leaf(region,'span,div,li',e=>text(e).replace(/\s/g,'').replace('：',':')==='商品ID:'+pid).length===1;
    });
  };
  const optionFor=kind=>{
    if(!combo || combo.getAttribute('aria-expanded')!=='true')return null;
    const ref=combo.getAttribute('aria-controls') || combo.getAttribute('aria-owns') || '';
    const box=ref && document.getElementById(ref);
    const pop=box && (box.closest('[class*="-select-dropdown"]') || box);
    if(!pop)return null;
    const options=all(pop,'[role=option],[class*="-select-item-option"]').filter(e=>!off(e));
    const exact=labels=>one(options.filter(e=>labels.includes(text(e).replace(/\s/g,'')) &&
      !options.some(parent=>parent!==e && parent.contains(e))));
    if(!exact(['计划']) || !exact(['商品','商品ID']))return null;
    return exact(kind==='计划'?['计划']:['商品','商品ID']);
  };
  const marker=Symbol.for('aixkom.planSearchResult');
  const stopWatch=()=>{window[marker]?.observer.disconnect();delete window[marker];};
  const busySel='[aria-busy="true"],.ant-spin-spinning,.aurora-qc-spin-spinning,.arco-spin-loading,[class^="loadingBlocks-"],[class^="loadingBlock-"]';
  const nestedSel='.aurora-qc-spin-nested-loading,.ant-spin-nested-loading';
  const listSel='[class^="tableContainer-"],[class*=" tableContainer-"]';
  const overlaySel='[class^="loadingOverlay-"],[class*=" loadingOverlay-"]';
  // Chengfang can wrap one list in two consecutive table containers and mount its
  // loading overlay on the outer one. A shared parent cannot attest either sibling's query.
  const listLayers=el=>{
    const layers=[];
    for(let n=el.closest(listSel);n;){
      layers.push(n);
      const parent=n.parentElement;
      if(!parent?.matches(listSel) || [...parent.children].some(s=>s!==n && s.matches(listSel)))break;
      n=parent;
    }
    return layers;
  };
  const scopedBusy=el=>{
    const nested=el.closest(nestedSel);
    const overlay=listLayers(el).some(layer=>[...layer.children].some(n=>n.matches(overlaySel) && visible(n)));
    return !!(overlay || el.closest(busySel) || all(nested || el.parentElement,busySel).some(n=>el.contains(n) || n.contains(el) ||
      nested && n.closest(nestedSel)===nested || n.parentElement===el.parentElement));
  };
  const watch=()=>{
    stopWatch();
    if(!a.pid || !a.token)return;
    const note={pid:a.pid,owner:a.owner,token:a.token,entered:false,settled:false};
    // The component can replace the entire table, footer and spinner during a single search.
    let el=table.region;
    let primed=!scopedBusy(el);
    const check=records=>{
      const former=el,formerLists=listLayers(el);
      if(!el.isConnected){
        const results=tables(document).filter(t=>t.headers.some(h=>info.includes(h)) && t.headers.some(h=>status.includes(h)));
        if(results.length!==1)return;
        el=results[0].region;
      }
      const spin=scopedBusy(el),lists=listLayers(el);
      if(!primed){primed=!spin;return;}
      // A fast request can mount and remove the official indicator before the observer callback runs.
      const transient=records.some(m=>{
        if(m.type!=='childList')return false;
        const outer=lists.includes(m.target) || formerLists.includes(m.target),inside=el.contains(m.target) || former.contains(m.target);
        if(!outer && !inside)return false;
        return [...m.addedNodes,...m.removedNodes].some(n=>n.nodeType===1 &&
          (outer && n.matches(overlaySel) || inside && (n.matches(busySel) || n.querySelector(busySel))));
      });
      if(spin || transient){note.entered=true;note.settled=false;}
      if(spin)return;
      if(note.entered && !note.settled){note.settled=true;note.settledAt=performance.now();}
    };
    note.observer=new MutationObserver(check);
    note.observer.observe(document.body,{subtree:true,childList:true,attributes:true,attributeFilter:['class','aria-busy']});
    window[marker]=note;
  };
  if(a.op==='filter_option')return {available:!!optionFor(a.kind)};
  if(a.op==='open_filter_mode'){
    if(!a.lookup || !searchMode || field.value || receipts.length || searchValues.length || !selector || off(combo))return {error:'无法确认当前搜索类型及空搜索框。'};
    if(combo.getAttribute('aria-expanded')!=='true'){
      selector.dispatchEvent(new MouseEvent('mousedown',{button:0,bubbles:true,cancelable:true}));
    }
    return {done:true};
  }
  if(a.op==='pick_filter_mode')return a.lookup && ['计划','商品'].includes(a.kind)?click(optionFor(a.kind)):{error:'搜索类型不可识别。'};
  if(a.op==='close_filter_mode'){
    if(combo?.getAttribute('aria-expanded')==='true')
      combo.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',code:'Escape',keyCode:27,which:27,bubbles:true}));
    return {done:true};
  }
  if(a.op==='filter'){
    const note=window[marker],tracked=!!note && note.token===a.token && note.pid===a.pid && note.owner===a.owner;
    const fresh=tracked && note.settled && performance.now()-note.settledAt>=200;
    return {usable:!!pf && (!!filterButton(pf)||inputLabel(pf).includes('回车')),value:pf?pf.value:field?field.value:null,
      mode:searchMode||'',switchable:!!(selector && searchMode),expanded:combo?.getAttribute('aria-expanded')==='true',
      applied:productApplied(a.pid),exact:officialReceipt(a.pid),busy:scopedBusy(table.region),loading_seen:tracked && note.entered,fresh};
  }
  if(a.op==='set_filter'){
    if(!a.lookup || !pf || pf.value!==a.before || (a.pid!=='' && !/^[1-9]\d{5,19}$/.test(a.pid)))
      return {error:'已识别的商品 ID 筛选与预期不一致。'};
    const button=wrap?null:filterButton(pf);
    if(!button && !inputLabel(pf).includes('回车'))return {error:'没有这个商品 ID 筛选的明确查询入口。'};
    // A previous refresh may start between the Python-side idle check and this event.
    // Return before editing the field so only the current search can own the next loading cycle.
    if(a.require_idle && scopedBusy(table.region))return {wait_for_idle:true};
    watch();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(pf,a.pid);
    pf.dispatchEvent(new Event('input',{bubbles:true}));
    if(!wrap)pf.dispatchEvent(new Event('change',{bubbles:true}));
    if(pf.value!==a.pid)return {error:'完整商品 ID 未在专用筛选框回显。'};
    if(button)return click(button);
    for(const type of ['keydown','keyup'])pf.dispatchEvent(new KeyboardEvent(type,{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true}));
    return {done:true};
  }

  if (a.op==='first'||a.op==='next') return pageStep(document,a.op);
  const ii=table.headers.findIndex(h=>info.includes(h)), si=table.headers.findIndex(h=>status.includes(h));
  const totalPattern=plans?/^共\s*([\d,，]+)\s*条计划$/:/^共\s*([\d,，]+)\s*(?:个|条)(?:商品)?$/;
  const totals=unique(leaf(document,'li,td,span,div',e=>totalPattern.test(text(e))).map(e=>Number(text(e).match(totalPattern)[1].replace(/[,，]/g,''))));
  const scopeOnly=a.op==='result_scope';
  if(!scopeOnly && totals.length!==1) return {list_pending:true,error:'未能确认当前列表唯一的表尾总数。'};
  const data=scopeOnly?[]:table.rows.filter(o=>!o.c.some(c=>totalPattern.test(text(c))) &&
    !o.c.every(c=>/^(暂无数据|暂无计划|暂无商品|暂无记录)$/.test(text(c))));
  if(data.some(o=>o.c.length!==table.headers.length)) return {list_pending:true,error:'表头与数据行列数不一致。'};
  if (a.op==='open') {
    const found=one(data.filter(o=>{
      const matches=[...text(o.c[ii]).matchAll(/(?:^|\s)ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/ig)];
      return matches.length===1 && matches[0][1]===a.plan;
    }));
    if(!plans || !found) return {error:'未能在计划信息列按完整 ID 唯一定位计划。'};
    if(a.lookup){
      const roster=one(leaf(found.c[ii],'button,a,span,div,[role="button"]',e=>text(e)==='抖音号'));
      if(roster)return click(roster);
    }
    const log=one(leaf(found.r,'button,a,span,div,[role="button"]',e=>text(e)==='日志'));
    return click(log);
  }
  if (a.op!=='page' && !scopeOnly) return {error:'无效的只读页面操作。'};
  const rows=data.map(({c})=>{
    const cell=c[ii];
    const details=leaf(cell,'span,div,p,a',e=>/^(?:商品\s*)?ID\s*[:：]?\s*\d/.test(text(e)))
      .flatMap(el=>[el.title,el.getAttribute('aria-label')]).filter(Boolean);
    return {info:text(cell),status:text(c[si]),dynamic:c.some(el=>/全店托管|托管全店|全店商品自动/.test(text(el))),
            details,links:all(cell,'a[href]').map(e=>e.href)};
  });
  const fields=all(document,'input'), label=e=>clean(e.getAttribute('aria-label') || e.placeholder || e.title);
  const term=one(fields.filter(e=>plans?/计划名称(?:或|\/)ID/.test(label(e)):/商品名称(?:或|\/)ID/.test(label(e))));
  const date=keyword=>{const e=one(fields.filter(n=>label(n)===keyword));return e?e.value:'';};
  const problems=[];
  const targeted=!!a.target && productApplied(a.target);
  const alternate=searchMode==='商品' && pf && (targeted || !pf.value);
  if ((!term && !alternate) || (term && term.value)) problems.push('已有搜索条件或搜索框无法识别');
  const known=e=>e===term || targeted && e===pf || /日期|每页|跳至|页码/.test(label(e));
  if(fields.some(e=>!e.closest('td,th,[role="row"]') && !known(e) && e.value &&
    !['checkbox','radio','hidden'].includes(e.type))) problems.push('列表仍有其他筛选值');
  const placeholders=leaf(document,'span,div,button',e=>/^(?:请?筛选投放状态|全部状态|全部投放状态|请?筛选计划状态|请选择投放状态)$/.test(text(e)));
  if(!placeholders.length) problems.push('未确认投放状态为全部');
  const more=leaf(document,'span,div,button',e=>/^更多筛选$/.test(text(e)));
  if(!more.length || leaf(document,'span,div,button',e=>/^(?:更多筛选\s*[(（]?[1-9]|已选\s*[1-9]\d*\s*[个项]筛选|当前筛选条件|已选筛选条件)/.test(text(e)) && text(e).length<100).length)
    problems.push('更多筛选的范围尚未核实');
  if([...q.keys()].some(k=>/^(?:product_?ids?|status|filter|search|searchValue|keyword|planName|marketingGoal)$/i.test(k) &&
       q.get(k) && !(targeted && productKeys.includes(k))))
    problems.push('列表地址仍带有限制范围的条件');
  if(a.target && !targeted)problems.push('尚未确认商品 ID 筛选已应用');
  if([['adStatusFilterType','0'],['costStatus','-1'],['customFilterType','-1']].some(([k,v])=>
     state.has(k) && (state.getAll(k).length!==1 || state.get(k)!==v)) ||
    [...state.keys()].some(k=>/^(status|keyword|search|searchValue|filter|product_?ids?)$/i.test(k) && state.get(k) &&
      !(targeted && (k==='searchValue' || productKeys.includes(k)))))
    problems.push('页面保存了限制范围的筛选条件');
  const scope={date_start:date('开始日期'),date_end:date('结束日期'),plan_search:term?term.value:alternate?'':null,
               filters:problems};
  const observed=window[marker];
  if(scopeOnly)return {bound:!!(targeted&&searchMode==='商品'&&officialReceipt(a.target)&&
    observed?.pid===a.target&&observed?.owner===a.owner&&observed?.token===a.token),scope,busy:scopedBusy(table.region)};
  // The official zero page keeps its normal headers and renders a summary row ("共0条计划").
  // It has no additional empty-state label. Only the selected, freshly loaded result may use this proof.
  const zero=targeted && searchMode==='商品' && officialReceipt(a.target) && !rows.length && totals[0]===0 && observed?.owner===a.owner &&
    observed?.pid===a.target && observed?.settled && performance.now()-observed.settledAt>=200 &&
    leaf(table.region,'td,span,div',e=>/^共\s*0\s*条计划$/.test(text(e))).length>0;
  return {rows,total:totals[0],scope,empty:empty(table.region) || !!zero,...pager(pageControls(document))};
}