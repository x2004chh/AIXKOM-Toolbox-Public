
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
