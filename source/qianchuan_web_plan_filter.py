"""Read-only controls and result acknowledgements for the plan list's search mode."""

FILTER_DOM = r"""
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
"""
