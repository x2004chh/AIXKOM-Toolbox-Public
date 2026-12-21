// Real picker column order and permission text. Only the simulated selection is persisted.
config=>{
  const panel=document.querySelector('#picker');
  const active=['授权生效'],managed=['投放即生效','已开启托管授权'],denied=['无权限','可申请'];
  const account=(id,grant,extra={})=>({id,grant,...extra});
  let people=[
    account('demo002',[...active,'可投商城'],{channel:'无权限'}),
    account('samplealpha1',active),
    account('managed',managed),
    account('other',denied),
    account('unread',['待核实'],{type:'授权生效'}),
    account('disabled',active,{disabled:true}),
    account('mixed',[...active,'未授权']),
  ];
  if(config.multiple){
    const summer=people.splice(1,1)[0];
    for(let i=people.length;i<21;i++)people.push(account('author_'+i,denied));
    people.push(summer);
  }
  if(config.duplicate)people[10]={...people[0],grant:denied};
  let current=1;
  const selected=new Set(config.selected||[]);
  window.authorChoices=[];
  const draw=()=>{
    panel.querySelector('table').innerHTML='<thead><tr>'+['','抖音号','授权类型','带货佣金率','授权状态','渠道品']
      .map(t=>'<th>'+t+'</th>').join('')+'</tr></thead><tbody>'+people.slice((current-1)*10,current*10)
        .map(p=>'<tr><td><label class="ovui-checkbox"><div class="ovui-checkbox__wrapper">'+
          '<input type="checkbox" data-id="'+p.id+'" '+(selected.has(p.id)?'checked':'')+' '+(p.disabled?'disabled':'')+
          '></div></label></td><td><div>'+p.id+'店铺</div><div>ID: '+p.id+'</div></td><td>'+(p.type||'联盟合作')+
          '</td><td>5%</td><td>'+p.grant.map(s=>'<div>'+s+'</div>').join('')+'</td><td>'+(p.channel||'-')+'</td></tr>').join('')+'</tbody>';
    const last=Math.ceil(people.length/10),pager=panel.querySelector('[data-pages]');
    pager.innerHTML='<ul class="ovui-page-turner ovui-page-turner--fill"><li class="ovui-page-turner__item '+
      (current===1?'ovui-page-turner__item--disabled':'')+'"><div class="ovui-icon ovui-page-turner__prev-icon">←</div></li>'+
      Array.from({length:last},(_,i)=>'<li class="ovui-page-turner__item '+(i+1===current?'ovui-page-turner__item--active':'ovui-page-turner__item')+
      '" data-page="'+(i+1)+'">'+(i+1)+'</li>').join('')+'<li class="ovui-page-turner__item '+(current===last?'ovui-page-turner__item--disabled':'')+
      '"><div class="ovui-icon ovui-page-turner__next-icon">→</div></li></ul>';
    pager.querySelectorAll('[data-page]').forEach(b=>b.onclick=()=>{current=Number(b.dataset.page);draw()});
    pager.querySelector('.ovui-page-turner__next-icon').parentElement.onclick=()=>{if(current<last){current++;draw()}};
    panel.querySelector('#count').textContent='当前商品已选：'+selected.size+'/30';
    panel.querySelectorAll('input[data-id]').forEach(c=>c.onchange=e=>{
      e.stopPropagation();
      if(c.checked)selected.add(c.dataset.id);else selected.delete(c.dataset.id);
      window.authorChoices.push(c.dataset.id);draw();
    });
    panel.querySelector('[data-total]').textContent='共 '+people.length+' 条记录';
  };
  const tally=[...panel.querySelectorAll('p')].find(n=>/共.*条记录/.test(n.textContent));
  tally.dataset.total='';
  const pag=document.createElement('div');pag.dataset.pages='';tally.after(pag);
  panel.hidden=false;draw();
  return true;
}
