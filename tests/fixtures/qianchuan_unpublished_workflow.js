(options)=>{
  const allEmpty=options?.allEmpty===true;
  const css=document.createElement('style');
  css.textContent='.fixture-panel{position:fixed;inset:10px;overflow:auto;background:white}';
  document.head.append(css);
  const create=(id,html)=>{
    const panel=document.createElement('section');
    panel.id=id;panel.className='fixture-panel';panel.hidden=true;
    panel.innerHTML=html;document.body.append(panel);return panel;
  };
  const trace=window.workflow={confirmations:0,couponConfirmations:0,applied:false,libraries:[],rosterClosures:0};
  const closeWithAnimation=(panel)=>{
    panel.hidden=true;
    const shell=document.createElement('div');
    shell.className='ovui-drawer fixture-panel';document.body.append(shell);
    setTimeout(()=>shell.remove(),250);
  };
  for(const id of ['accept','cancel'])document.getElementById(id).onclick=()=>{
    trace.rosterClosures++;closeWithAnimation(document.getElementById('picker'));
  };
  const auto=[...document.querySelectorAll('label')].find(l=>l.innerText==='联盟合作达人自动投').querySelector('input');
  const confirm=create('auto-confirm','<h2>确定要关闭联盟合作达人自动投吗？</h2><button>取消</button><button>确认</button>');
  const wrap=document.createElement('div');wrap.className='aurora-qc-modal-wrap';
  wrap.style='position:fixed;inset:0;pointer-events:none';
  document.body.append(wrap);wrap.append(confirm);
  confirm.style.pointerEvents='auto';
  confirm.classList.add('ovui-modal');
  auto.addEventListener('click',e=>{e.preventDefault();setTimeout(()=>{confirm.hidden=false},140)});
  confirm.querySelector('button:last-child').onclick=()=>{
    trace.confirmations++;auto.checked=false;
    // The real WebView can retain the visible-sized modal after its interaction layer has left.
    setTimeout(()=>{
      confirm.classList.remove('ovui-modal');
      confirm.classList.add('aurora-qc-modal','aurora-qc-zoom-leave','aurora-qc-zoom-leave-active','aurora-qc-zoom');
      confirm.style='position:fixed;left:390px;top:269px;width:500px;height:292px;pointer-events:none';
    },160);
  };
  const coupon=document.getElementById('benefit-switch');
  const couponPrompt=create('coupon-confirm','<div><span>确定放弃智能优惠券专属的平台补贴吗？</span></div>'+
    '<p>对已下单用户优化了发券功能</p><label><input type="checkbox">不再提醒</label><button>再想想</button><button>仍要关闭</button>');
  couponPrompt.setAttribute('role','dialog');
  couponPrompt.classList.add('aurora-qc-modal','aurora-qc-zoom-appear','aurora-qc-zoom-appear-active');
  couponPrompt.style='position:fixed;left:590px;top:386px;width:290px;height:136px;pointer-events:none;opacity:0';
  coupon.onclick=()=>setTimeout(()=>{couponPrompt.hidden=false},140);
  couponPrompt.querySelector('button:last-child').onclick=()=>{
    trace.couponConfirmations++;coupon.setAttribute('aria-checked','false');
    couponPrompt.classList.remove('aurora-qc-zoom-appear','aurora-qc-zoom-appear-active');
    couponPrompt.classList.add('aurora-qc-zoom-leave','aurora-qc-zoom-leave-active');
  };
  const material=create('fixture-material','<h2>添加自选素材</h2><div id="tabs"></div><h3>素材</h3>'+
    '<p id="vcount"></p><p id="assetcount"></p><div id="saved-ids"></div><button id="open-videos">添加视频</button>'+
    '<h3>标题</h3><p>已添加：0/30</p><h4>素材预览</h4><p>全部商品共添加：0</p><button id="material-cancel">取消</button>'+
    '<button id="material-confirm">确定</button>');
  const library=create('fixture-library','<h2>我的视频</h2><input placeholder="请选择" value="抖音号主页素材"><input placeholder="请选择">'+
    '<input placeholder="请输入抖音主页视频分享链接搜索"><input placeholder="请选择" value="全域投放/按创建时间从近到远">'+
    '<label><input type="checkbox" checked>过滤不良素材</label><label><input type="checkbox">只看双佣金生效素材</label>'+
    '<div id="video-card"><input id="vid-check" type="checkbox"><p>作品ID：4234567890</p>'+
      '<p>商品ID：3911111111111111111</p><p>抖音号：first</p></div>'+
    '<p id="video-total"></p><p id="video-chosen"></p><button id="video-cancel">取消</button><button id="video-confirm">确定</button>');
  const byId=id=>document.getElementById(id);
  let current='first',selected=false;
  const redraw=()=>{
    const tabs=byId('tabs');tabs.replaceChildren();
    for(const [i,handle] of ['first','second'].entries()){
      const tab=document.createElement('button');tab.textContent='店铺'+i;tab.setAttribute('role','tab');
      tab.setAttribute('aria-selected',String(handle===current));
      tab.onclick=()=>{current=handle;selected=handle==='first'&&trace.applied;redraw()};tabs.append(tab);
    }
    byId('vcount').textContent='视频('+Number(selected)+')';
    byId('assetcount').textContent='已添加：'+Number(selected);
    byId('saved-ids').textContent=selected?'作品ID：4234567890':'';
  };
  const cell=document.querySelector('table tr').cells[1],button=cell.querySelector('button');
  button.onclick=()=>{current='first';selected=trace.applied;redraw();material.hidden=false};
  byId('open-videos').onclick=()=>{
    trace.libraries.push(current);library.hidden=false;
    const available=current==='first'&&!allEmpty;
    byId('video-card').hidden=!available;byId('vid-check').checked=selected;
    byId('video-total').textContent=available?'共 1 条记录':'暂无可选视频，可能原因：此商品没有该号主页作品';
    byId('video-chosen').textContent='已选择 '+Number(selected)+'：';
  };
  byId('vid-check').onchange=e=>byId('video-chosen').textContent='已选择 '+Number(e.target.checked)+'：';
  byId('video-cancel').onclick=()=>closeWithAnimation(library);
  byId('video-confirm').onclick=()=>{selected=byId('vid-check').checked;closeWithAnimation(library);redraw()};
  byId('material-cancel').onclick=()=>closeWithAnimation(material);
  byId('material-confirm').onclick=()=>{
    if(current==='first')trace.applied=selected;
    cell.firstChild.textContent='共 '+Number(trace.applied)+' 条自选素材 0 条标题 ';
    closeWithAnimation(material);
  };
  return true;
}
