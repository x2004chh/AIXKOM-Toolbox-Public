// Local Chromium replica of the native homepage library. All network requests are intercepted.
options => {
  const {product, other, ids} = options;
  const actors = ['first','second'];
  let actor = 'first', tentative = [], highlighted = new Set();
  const committed = {first: [], second: []};
  const counter = window.rollingCounts = {covers: [], libraries: [], libraryConfirm: 0, formConfirm: 0, foreign: 0, scroll: 0};
  const create = (tag, cls, text) => {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text) el.textContent = text;
    return el;
  };
  const makePanel = (id, html) => {
    const el = create('section', 'ovui-drawer');
    el.id = id;
    el.style.cssText = 'position:fixed;inset:12px;overflow:auto;background:white';
    el.hidden = true;
    el.innerHTML = html;
    document.body.append(el);
    return el;
  };
  const parent = makePanel('rolling-parent',
    '<h2>添加自选素材</h2><div class="actors"></div><h3>素材</h3><button class="add">添加视频</button>'+
    '<section class="materials-content"><p class="count"></p><p class="videos"></p><p>图文 (0)</p>'+
    '<div data-auto-id="create-material-selected" class="oc-create-material-selected-wrapper materials-card"></div></section>'+
    '<h3>标题</h3><p>已添加：0/30</p><h4>素材预览</h4><p>全部商品共添加：0/3000</p>'+
    '<footer><button>取消</button><button>确定</button></footer>');
  const library = makePanel('rolling-library',
    '<h2>我的视频</h2><input value="抖音号主页素材"><input><input placeholder="请输入抖音主页视频分享链接搜索">'+
    '<label><input type="checkbox" checked>过滤不良素材</label><label><input type="checkbox">只看双佣金生效素材</label>'+
    '<input value="全域投放/按创建时间从近到远"><div class="viewport"></div><p class="selection"></p>'+
    '<footer><button>取消</button><button>确定</button></footer>');
  const pic = i => options.sameCover && i === 1 ? 0 : i;
  const video = i => options.sharedVideo && i === 1 ? 'vfixture90000' : 'vfixture9000'+i;
  const uid = '66000012345';
  const content = (i, inParent) => {
    const el = create('div', 'oc-create-material-card-content oc-create-material-card-select');
    const show = create('div', 'oc-create-material-card-content-show');
    const cover = create('div','oc-image oc-image-square oc-create-material-card-content-show-img');
    const image = document.createElement('img');
    // Distinct signed variants share the official object path. Images never leave the fixture.
    image.src = 'https://p3-sign.douyinpic.com/test-only/rolling-'+pic(i)+'~'+(inParent?'preview':'list')+'.jpg?seed=fixture';
    image.width = 40; image.height = 55;
    cover.append(image); show.append(cover);
    if (inParent) {
      const player = create('div');
      player.setAttribute('data-auto-id','OcVideoPlayer');
      player.id = video(i)+'01';
      player.hidden = true;
      show.append(player);
    }
    el.append(show);
    return el;
  };
  const renderParent = () => {
    const tabs = parent.querySelector('.actors');
    tabs.replaceChildren();
    for (const [idx, handle] of actors.entries()) {
      const tab = create('div', 'ovui-tabs__tab'+(handle===actor?' ovui-tabs__tab--active':''));
      tab.append(create('span', null, '店铺'+idx));
      tab.onclick = () => { actor=handle; tentative=[...committed[actor]]; renderParent(); };
      tabs.append(tab);
    }
    parent.querySelector('.count').textContent = '已添加：'+tentative.length;
    parent.querySelector('.videos').textContent = '视频 ('+tentative.length+')';
    const selected = parent.querySelector('[data-auto-id="create-material-selected"]');
    selected.replaceChildren();
    for (const i of tentative) {
      const card = create('div','oc-create-material-card-wrapper oc-create-material-selected-item');
      card.setAttribute('data-auto-id','create-material-card');
      card.append(content(i,true));
      selected.append(card);
    }
  };
  const displayCount = () => {
    const n=options.incrementalFooter?[...highlighted].filter(i=>!committed[actor].includes(i)).length:highlighted.size;
    library.querySelector('.selection').textContent='已选择 '+n+'：';
  };
  const renderLibrary = () => {
    const view = library.querySelector('.viewport');
    view.replaceChildren();
    if (actor==='second') {
      view.append(create('p',null,'暂无可选视频，可能原因：'),create('p',null,'未获得视频授权或视频不符合要求。'));
      displayCount();
      return;
    }
    const container = create('div','ovui-infinite-scroll'+(options.unfinished?'':' ovui-infinite-scroll--nomore'));
    const body = create('div','create-material-list-card-container-body');
    container.append(body);
    for (const [i,id] of ids.entries()) {
      const item = create('div','create-material-list-card-item');
      const card = create('div','oc-create-material-card-wrapper');
      const pid = i===options.otherIndex ? other : product;
      const attrs = {'data-auto-id':'create-material-card',type:'video',itemid:id,awemeitemid:id,
        productid:pid,awemeuid:uid,authoruid:uid,videoid:video(i),materiallistkey:[uid,pid,video(i)].join('-')};
      for (const [key,value] of Object.entries(attrs)) card.setAttribute(key,value);
      const el = content(i,false);
      el.classList.toggle('oc-create-material-card-selected',highlighted.has(i));
      el.querySelector('.oc-create-material-card-content-show-img').onclick = () => {
        counter.covers.push(id);
        if (highlighted.has(i)) highlighted.delete(i); else highlighted.add(i);
        el.classList.toggle('oc-create-material-card-selected',highlighted.has(i));
        displayCount();
      };
      card.append(el,create('p','oc-create-material-card-name','合成素材 '+i));
      item.append(card); body.append(item);
      item.scrollIntoView = () => {counter.scroll++;};
    }
    if (!options.unfinished) container.append(create('p',null,'没有更多了'));
    view.append(container);
    displayCount();
  };
  const entry=document.querySelector('table').rows[0].cells[1].querySelector('button');
  entry.onclick = () => {actor='first';tentative=[...committed[actor]];renderParent();parent.hidden=false;};
  parent.querySelector('.add').onclick = () => {
    counter.libraries.push(actor);
    highlighted = new Set(tentative); renderLibrary(); library.hidden=false;
  };
  library.querySelector('footer button').onclick = () => {library.hidden=true;};
  library.querySelector('footer button:last-child').onclick = () => {
    counter.libraryConfirm++; tentative=[...highlighted]; renderParent(); library.hidden=true;
  };
  parent.querySelector('footer button').onclick = () => {parent.hidden=true;};
  parent.querySelector('footer button:last-child').onclick = () => {
    counter.formConfirm++; committed[actor]=[...tentative];parent.hidden=true;
    if(actors.some(handle=>committed[handle].length)) entry.textContent='管理自选素材';
  };
  window.addUnknownMaterialDialog = () => {
    const dialog=makePanel('foreign-material-modal','<h2>账户需要确认其他设置</h2><button>确定</button>');
    dialog.setAttribute('role','dialog');dialog.hidden=false;
    dialog.querySelector('button').onclick=()=>counter.foreign++;
  };
  return true;
}
