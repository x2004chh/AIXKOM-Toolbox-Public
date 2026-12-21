(mode)=>{
  const counts=window.deliveryCounts={first:0,confirm:0,cancel:0,other:0};
  const copy=['为保证乘方投放的唯一性，温馨提示您:',
    '乘方投放时，受互斥影响的放量投放-全域投放计划、控成本投放-全域投放计划将被删除（如有）。同时小店随心推订单将被终止，终止后不可恢复。',
    '若当前商品和抖音号已在全域投放，也可前往全域升级为乘方计划，升级后原有全域计划投放数据不受影响。'];
  const create=()=>{
    const panel=document.createElement('section');panel.setAttribute('role','dialog');
    panel.className='aurora-qc-modal aurora-qc-zoom-appear aurora-qc-zoom-appear-active';
    panel.style='position:fixed;inset:10px;background:white';
    for(const line of copy){const p=document.createElement('p');p.textContent=line;panel.append(p)}
    const icon=document.createElement('button');icon.className='aurora-qc-modal-close';icon.setAttribute('aria-label','关闭');
    icon.onclick=()=>counts.other++;panel.prepend(icon);
    const cancel=document.createElement('button'),confirm=document.createElement('button');
    cancel.textContent='取消';confirm.textContent='确认发布';panel.append(cancel,confirm);
    cancel.onclick=()=>{
      counts.cancel++;
      if(mode==='cancel-stuck')return;
      if(mode==='changed-after-cancel')document.querySelector('[aria-label="投放日预算"]').value='901';
      panel.className='aurora-qc-modal aurora-qc-zoom-leave-active';
      panel.style.pointerEvents='none';panel.querySelectorAll('button').forEach(b=>b.style.pointerEvents='none');
    };
    confirm.onclick=()=>{
      counts.confirm++;
      if(mode!=='no-receipt'){panel.remove();document.getElementById('ok').hidden=false;}
    };
    if(mode==='different-copy')panel.querySelector('p').textContent='其他需要确认的变更';
    return panel;
  };
  document.getElementById('publish').onclick=()=>{
    counts.first++;
    setTimeout(()=>{
      const panel=create();document.body.append(panel);
      if(mode==='duplicate')document.body.append(create());
      if(mode==='changed-draft')document.querySelector('[aria-label="综合营销ROI目标"]').value='99';
    },70);
  };
  return true;
}
