() => {
  let roi='3.20',paused=false,last='',before='';
  window.roiConfirm=0;window.pauseConfirm=0;
  const stamp=()=>new Intl.DateTimeFormat('sv-SE',{timeZone:'Asia/Shanghai',year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',second:'2-digit',hourCycle:'h23'}).format(new Date());
  function decorate(){
    const main=document.querySelector('main'),row=main.querySelector('tbody tr');
    if(!row || !row.textContent.includes('88111111') || row.dataset.decorated)return;
    row.dataset.decorated='yes';
    const info=row.cells[0];
    info.innerHTML='<span>86013 26.11.30</span> <span>ID：88111111</span> 1 商品 1 抖音号 素材';
    const cell=row.cells[2];
    for(const word of ['综合营销ROI目标','已选主页视频：0 条','所选抖音号ID：demo002'])cell.insertAdjacentHTML('beforeend','<div>'+word+'</div>');
    row.cells[1].innerHTML='<span>'+(paused?'已暂停':'投放中')+'</span>';
    if(!paused){
      const b=document.createElement('button');b.textContent='暂停计划';cell.append(b);
      b.onclick=()=>{paused=true;window.pauseConfirm++;row.cells[1].innerHTML='<span>已暂停</span>';b.remove();};
    }
    const edit=document.createElement('button');edit.setAttribute('aria-label','编辑综合营销ROI目标');edit.textContent='改';cell.append(edit);
    edit.onclick=()=>{
      const dlg=document.createElement('div');dlg.setAttribute('role','dialog');
      dlg.innerHTML='<label>综合营销ROI目标 <input type="number" id="overallRoiInputNumber"></label><button>取消</button><button>确定</button>';
      main.append(dlg);const input=dlg.querySelector('input');input.value=roi;
      dlg.lastElementChild.onclick=()=>{before=roi;roi=input.value;last=stamp();window.roiConfirm++;dlg.remove();};
    };
    const dlg=main.querySelector('[role=dialog]');
    if(dlg && dlg.querySelector('[role=tab]')){
      const headers=['操作时间','操作类型','操作内容','操作人','操作来源','操作IP'];
      const since=stamp().slice(0,10);
      dlg.insertAdjacentHTML('beforeend',
        '<p>综合营销ROI目标： '+roi+'</p><span>当前周期：</span><input placeholder="请选择开始日期" value="2020-01-01"><span>~</span><input placeholder="请选择结束日期" value="'+since+'"><span>操作内容</span><span>：</span><span>操作人</span><input placeholder="请选择">'+
        '<table><thead><tr>'+headers.map(v=>'<th>'+v+'</th>').join('')+'</tr></thead><tbody>'+(last?'<tr>'+[last,'修改','综合营销ROI目标：'+before+' → '+roi,'店主','千川','本地'].map(v=>'<td>'+v+'</td>').join('')+'</tr>':'')+'</tbody></table>'+
        (last?'':'<p>暂无数据</p>')+'<p>共 '+(last?1:0)+' 条记录</p>');
    }
  }
  const observer=new MutationObserver(decorate);observer.observe(document.querySelector('main'),{childList:true,subtree:true});decorate();
}

