import sys,os,tempfile,json,time
from pathlib import Path
sys.path.insert(0,str(Path.cwd()/'migration/r05'))
import compare_bridge as harness
base=Path(sys.argv[1])
harness.EXE=base/'aixkom-toolbox-rustdev.exe'
harness.TITLE="AIXKOM电商工具箱（自用版）"
scratch=Path(tempfile.mkdtemp(prefix='aixkom-inline-'))
data=scratch/'isolated'
data.mkdir()
import sqlite3,contextlib
store=data/'douyin-publish'
store.mkdir()
legacy=store/'plan.json'
legacy.write_text('{}')
def videos():
 with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
  return [json.loads(body) for body, in db.execute("select body from videos order by position")]
with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
 assert page.invoke("ping")=="pong"
 assert page.click("任务中心")
 harness.wait_until(lambda:page.eval("document.body.innerText.includes('本机推理队列')"))
 page.eval("document.querySelector('[aria-label=关闭任务中心]').click()")
 print('task center OK',flush=True)
 code=Path("src-tauri/src/douyin_publish/ego.inc").read_text("utf8")
 part=code[code.index('  const previewAuthor='):code.index('  ready=!!data.cover')]
 checks=page.eval("""(()=>{
  const host=document.createElement('iframe')
  document.body.appendChild(host)
  try{
   const doc=host.contentDocument
   return (document=>{"""+part+"""
    const video='<span class="user-name-x">@测试 男装甲</span>'
    const cover='<div class="avatar-box-x"><span class="nickname-2">测试 男装甲</span></div>'
    const alt=cover.replace('测试 男装甲','另一个号')
    function test(html){
     document.body.innerHTML=html
     return previewAuthor({nickname:'测试 男装甲',wait:false})
    }
    const fake='<div class="cover-info-y occupy-position-x"><div class="describe-t">************************</div>'+cover.replace('测试 男装甲','***')+'</div>'
    return [test(cover+fake.repeat(5)),test(fake.repeat(5)),test(cover+fake.replace('occupy-position-x','')),test(cover+fake.replace('************************','实际作品')),test(video+video),test(cover+cover+video),test(cover+alt),
     test(video+'<div style="display:none">'+alt+'</div>'),test(cover+'<section aria-hidden="true">'+alt+'</section>'),
     test(video+'<section style="opacity:0">'+alt+'</section>'),test(alt+alt),test(''),
     test(cover.replace('测试 男装甲','测试&nbsp;男装甲')+video),test(cover.replace(' ','  ')+alt)]
    })(doc)
  }finally{host.remove()}
 })()""")
 print(checks,flush=True)
 assert checks==['一致','未读取到发布预览昵称','预览昵称不一致，请检查发布账号','预览昵称不一致，请检查发布账号','一致','一致','预览昵称不一致，请检查发布账号','一致','一致','一致','预览昵称与登录账号不符','未读取到发布预览昵称','一致','预览昵称不一致，请检查发布账号']
 print('PASS 14 WebView2 DOM tests for preview identity',flush=True)
 # Exercise the actual shop DOM reader on a synthetic table. No navigation.
 reader=Path("crates/dedicated-session/src/catalog.js").read_text("utf8")
 observed=page.eval("""(()=>{
  const root=document.createElement('div'); document.body.appendChild(root);
  try {
   const d=root.attachShadow({mode:"open"});
   d.innerHTML='<button role="tab" aria-selected="true" aria-controls="list">售卖中</button><section><input placeholder="商品名称/商品ID/商家编码"><button>查询</button><button>重置</button></section><div id="list"><table><thead><tr><th>商品信息</th><th>库存</th><th>总销量</th></tr></thead><tbody><tr><td>夹克 ID:1234567890123456789</td><td>7654</td><td>1,234<br>94%好评<br>生成</td></tr></tbody></table><span>共 1 件商品</span></div>';
   const probe=((document,location)=>("""+reader+"""))(d,{origin:"https://fxg.jinritemai.com",pathname:"/ffa/g/list"});
   const on=probe('stock:on:sample');
   d.querySelector('button').innerText='已下架';
   d.querySelector('td:last-child').innerText='0';
   const off=probe('stock:off:sample');
   d.querySelector('th:last-child').innerText='近30天销量';
   return [on.shelf,on.sales,off.shelf,off.sales,probe('stock:off:sample').sales];
  }finally{root.remove()}
 })()""")
 assert observed==["on",["1234"],"off",["0"],[None]],observed
 print("PASS DOM cumulative sales, off shelf, ignores stock and 30-day sales",flush=True)
 harness.wait_until(lambda:page.click("抖音发布"))
 root="document.querySelector('[data-publish-root]')?.shadowRoot"
 def js(code):
  return page.eval("(()=>{const r="+root+";if(!r)return false;"+code+"})()")
 harness.wait_until(lambda:js("return !!r.querySelector('.target')"),timeout=12)
 def click(key):
  assert js("const e=r.querySelector('[data-act=\""+key+"\"]');if(!e||e.disabled)return false;e.click();return true")
 def wait(cond):
  harness.wait_until(lambda:js('return '+cond),timeout=12)
 print("mount",js("return [document.querySelector('.topbar').getBoundingClientRect().bottom,r.host.getBoundingClientRect().top,r.querySelector('main').clientWidth,r.querySelector('main').scrollWidth,r.querySelectorAll('nav button').length,r.querySelectorAll('.appbar').length,r.querySelectorAll('.target').length,getComputedStyle(r.querySelector('.shell')).display,r.querySelector('footer').getBoundingClientRect().bottom,innerHeight]"),flush=True)
 assert js("return r.host.getBoundingClientRect().top>=document.querySelector('.topbar').getBoundingClientRect().bottom && r.querySelector('main').clientWidth>700 && r.querySelector('main').scrollWidth<=r.querySelector('main').clientWidth && r.querySelectorAll('nav button').length===6 && !r.querySelector('.appbar') && r.querySelector('footer').getBoundingClientRect().bottom<=innerHeight+1")
 click('target:1');wait("r.querySelectorAll('.target.checked').length===2")
 for i,t in enumerate(["发布工作台","排期日历","商品库","账号管理","规则中心","任务与通知"]):
  click('nav:'+str(i));wait("r.querySelector('h1').textContent==="+json.dumps(t))
 print('six pages OK',flush=True)
 click('nav:0');wait("!!r.querySelector('.target')")
 click('pref:0');wait("!!r.querySelector('.dialog')")
 js("r.querySelector('textarea').value='保留这个未保存的偏好';return true")
 assert page.click("工作台")
 harness.wait_until(lambda:js("return !!r.host.closest('[hidden]')"))
 assert page.click('抖音发布')
 wait("!r.host.closest('[hidden]')&&r.querySelector('textarea')?.value==='保留这个未保存的偏好'")
 click('close');wait("!r.querySelector('.dialog')")
 print("same main window, unchanged draft",flush=True)
 click('pref:0');wait("!!r.querySelector('[data-style-read]')")
 assert js("return r.querySelector('[name=toneEnabled]').value==='0'")
 js("r.querySelector('[data-style-read]').click();return true")
 wait("r.querySelector('[name=toneEnabled]')?.value==='1'&&r.querySelector('[name=toneCart]')?.value===''&&r.querySelector('[name=toneMode]')?.value==='1'")
 assert js("return r.querySelector('.historyStyle').textContent.includes('采用 2 条文案')")
 click('savepref');wait("!r.querySelector('.dialog')")
 click('nav:3');wait("!!r.querySelector('[data-act=addaccount]')")
 click('pref:1');wait("!!r.querySelector('[data-style-read]')")
 assert js("return r.querySelector('[name=toneEnabled]').value==='0'&&!r.querySelector('[name=toneCopy]')")
 click('pref:0');wait("r.querySelector('[name=toneEnabled]')?.value==='1'")
 assert js("return r.querySelector('[name=toneCopy]').value.includes('参考长度约')")
 click('close');wait("!r.querySelector('.dialog')")
 with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
  saved=db.execute('select body from settings').fetchone()[0]
  assert '今天试试短外套' not in saved and json.loads(saved)['accounts'][0]['tone']['samples']==2
 print('PASS history summary, isolation, save, no raw samples in settings',flush=True)
 click('nav:2');wait("!!r.querySelector('[data-act=goods]')")
 click('goods');wait("!!r.querySelector('textarea[name=catalog]')")
 js("r.querySelector('textarea[name=catalog]').value+='K801\\t测试商品\\t黑色\\t123456\\thttps://example.org/123456\\t99';return true")
 click('paste');wait("!r.querySelector('.dialog')&&r.querySelector('.mini')?.textContent.includes('123456')")
 click('nav:0');wait("!!r.querySelector('.target')")
 print('shop product import OK',flush=True)
 def quota_field(name,value):
  assert js("const e=r.querySelector('.dialog [name="+name+"]');e.value='"+str(value)+"';e.dispatchEvent(new Event('change',{bubbles:true}));return true")
 click('account:0');wait("!!r.querySelector('[name=tier]')")
 quota_field('tier',0)
 wait("r.querySelector('[name=cap]').disabled && !r.querySelector('[data-act=saveaccount]').disabled")
 click('saveaccount');wait("!r.querySelector('.dialog')")
 click('account:0');wait("r.querySelector('[name=tier]')?.value==='0'")
 quota_field('tier',4)
 quota_field('cap',10)
 quota_field('tier',3)
 wait("r.querySelector('[name=cap]').value==='5' && r.textContent.includes('已调整为 5 条')")
 quota_field('tier',1)
 wait("r.querySelector('[name=cap]').value==='1'")
 quota_field('cap',0)
 quota_field('tier',4)
 wait("r.querySelector('[name=cap]').value==='0'")
 quota_field('cap','')
 click('saveaccount');wait("!r.querySelector('.dialog')")
 print('PASS unknown tier, constrained cap, weekly, pause, reset',flush=True)
 clip=scratch/'K801_展示.mp4'
 import subprocess
 subprocess.run([str(base/'runtime/liveclip/bin/ffmpeg.exe'),'-nostdin','-loglevel','error','-f','lavfi','-i','color=c=black:s=160x280:r=5:d=1','-threads','1',str(clip)],check=True,creationflags=subprocess.CREATE_NO_WINDOW)
 page.bridge("r05_test_drop",[str(clip)])
 wait("r.querySelectorAll('.row:not(.head)').length===2")
 wait("r.querySelector('.fillAI')&&!r.querySelector('.fillAI').disabled")
 print("native drop, 2 accounts",js("return [...r.querySelectorAll('.row:not(.head)')].map(el=>[el.querySelector('.time').innerText,el.querySelector('img').naturalWidth])"),flush=True)
 assert js("return r.querySelector('.time').textContent.startsWith('00:00')&&r.querySelector('.thumb img').naturalWidth===180")
 assert legacy.read_text()=='{}' and any('K801_展示' in r['path'] for r in videos())
 def cart_rule(enable):
  click('account:0');wait("!!r.querySelector('[name=displayCart]')")
  assert js("return r.querySelector('[name=speechCart]').value==='1'")
  js("r.querySelector('[name=displayCart]').value='"+str(int(enable))+"';return true")
  click('saveaccount');wait("!r.querySelector('.dialog')")
 cart_rule(True)
 assert videos()[0]['attach'] and videos()[0]['product']=='123456' and not videos()[1]['attach'],[(v['a'],v['product'],v['attach']) for v in videos()]
 click('edit:1');wait("!!r.querySelector('.drawer [name=product]')")
 def choose(key,idx):
  assert js("const e=r.querySelector('.drawer [name="+key+"]');e.value='"+str(idx)+"';e.dispatchEvent(new Event('change',{bubbles:true}));return true")
 choose('account',1)
 wait("!r.querySelector('.drawer [name=product]')")
 choose('account',0)
 wait("!!r.querySelector('.drawer [name=product]')")
 choose('attachment',2)
 wait("!r.querySelector('.drawer [name=product]')")
 click('saveedit');wait("!r.querySelector('.dialog')")
 assert videos()[0]['custom_attach'] and not videos()[0]['attach']
 cart_rule(True)
 assert not videos()[0]['attach'] and not videos()[0]['product']
 click('edit:1');wait("!!r.querySelector('.drawer [name=attachment]')")
 choose('attachment',0)
 wait("!!r.querySelector('.drawer [name=product]')")
 click('saveedit');wait("!r.querySelector('.dialog')")
 assert not videos()[0]['custom_attach'] and videos()[0]['product']=='123456'
 print('PASS switch account, per-video override, resume account rule',flush=True)
 cart_rule(False)
 assert not videos()[0]['attach'] and not videos()[0]['product']
 print('PASS independent account cart rules and SKU allocation',flush=True)
 click('edit:1');wait("!!r.querySelector('.drawer')")
 js("r.querySelector('textarea[name=title]').value='测试穿搭';r.querySelector('input[name=tags]').value='男装';return true")
 def preview(selector):
  t=time.perf_counter()
  assert js("const b=r.querySelector('"+selector+"');if(!b)return false;b.click();return true")
  try:
   harness.wait_until(lambda:js("return r.querySelector('video')?.readyState>=2"),timeout=45)
  except:
   print(js("const v=r.querySelector('video');return [r.querySelector('dialog')?.innerText,v?.readyState,v?.networkState,v?.error?.message]"),flush=True)
   raise
  print('first frame ms',round((time.perf_counter()-t)*1000),js("const v=r.querySelector('video');return [v.videoWidth,v.videoHeight,v.duration,v.paused]"),flush=True)
 def stop_preview():
  js("r.querySelector('[data-close-player]').click();return true")
  wait("!r.querySelector('dialog')&&!r.querySelector('video')")
 assert js("return r.querySelectorAll('.drawer [data-preview]').length===1 && !!r.querySelector('.drawer button.thumb[data-preview]') && !Array.from(r.querySelectorAll('.drawer button')).some(b=>b.innerText.trim()==='预览视频')")
 print("PASS only thumbnail remains as preview control in editor",flush=True)
 preview('.drawer [data-preview]')
 stop_preview()
 assert js("return r.querySelector('textarea[name=title]').value==='测试穿搭'")
 print('PASS in-place preview preserves unsaved input',flush=True)
 click('saveedit');wait("!r.querySelector('.dialog')&&!!r.querySelector('.badge.s1')")
 click('review');wait("!!r.querySelector('[data-act=confirm]')")
 click('confirm');wait("!!r.querySelector('[data-act=\"cancel:1\"]')")
 assert videos()[0]['confirmed'] and not videos()[0]['delivery']
 assert js("""return r.querySelector('h1').textContent==='排期日历'&&r.querySelectorAll('[data-day]').length>=28 && !r.querySelector('[data-act=publishall]') && r.querySelector('[data-day][aria-pressed=true]').dataset.day==='"""+videos()[0]['time'][:10]+"""'""")
 assert js("return r.querySelector('main').scrollWidth<=r.querySelector('main').clientWidth")
 assert js("""return !!r.querySelector('.planCalendar .calTools button.primary') && !r.querySelector('.planCalendar .calTools button.primary').disabled""")
 assert js("""r.querySelector('[aria-label="下个月"]').click();return true""")
 wait("!r.querySelector('.planLine')")
 assert js("""r.querySelector('[aria-label="上个月"]').click();return true""")
 wait("""!!r.querySelector('[data-day=" """ .strip()+videos()[0]['time'][:10]+""""]')""")
 js("""r.querySelector('[data-day=" """ .strip()+videos()[0]['time'][:10]+""""]').click();return true""")
 wait("!!r.querySelector('.planLine')")
 assert js("""const a=r.querySelector('[aria-label="日历发布账号"]');a.value='1';a.dispatchEvent(new Event('change',{bubbles:true}));return true""")
 wait("!r.querySelector('.planLine')")
 click('nav:5');wait("!!r.querySelector('[data-act=publishall]') && !r.querySelector('.calGrid')")
 assert js("return r.querySelector('h1').textContent==='任务与通知'")
 print('PASS month navigation, date detail, account filter and separate tasks',flush=True)
 click('cancel:1');wait("!r.querySelector('[data-act=sendbatch]')||r.querySelector('[data-act=sendbatch]').disabled")
 assert not videos()[0]['confirmed']
 click('nav:0');wait("!!r.querySelector('.target')")
 print("edit, local plan and cancellation OK",flush=True)
 if len(sys.argv)>2:
  # A short local fixture only. Test doubles block model, browser and delivery.
  voice=Path(sys.argv[2]).resolve(strict=True)
  page.bridge("r05_test_drop",[str(voice)])
  def finished():
   rows=videos()
   return len(rows)==4 and all(r['error'] for r in rows if r['path']==str(voice))
  harness.wait_until(finished,timeout=150)
  rows=[r for r in videos() if r['path']==str(voice)]
  assert len(rows)==2
  print('shared ASR',[(r['backend'],len(r['voice']),r['error']) for r in rows],flush=True)
  assert all(r['backend'] in ('Cuda','Cpu') and '离线测试' in r['error'] and not r['delivery'] for r in rows)
  assert rows[0]['voice']==rows[1]['voice'] and len(rows[0]['voice'])>=4
  print('synthetic fixture transcript', rows[0]['voice'][:55],flush=True)
 assert page.click("工作台")
 assert page.click("抖音发布")
 click('nav:2');wait("!!r.querySelector('[name=storeName]')")
 js("r.querySelector('[name=storeName]').value='第三测试店';return true")
 click('addshop');wait("!!r.querySelector('[data-act=\"shop:2\"]')")
 click('nav:3');wait("!!r.querySelector('[name=platform]')")
 assert js("return !r.querySelector('[name=profile],[name=nickname],[name=handle]') && r.querySelector('[name=platform]').value==='douyin'")
 click('profiles');wait("r.querySelector('[name=existing]')?.value==='7'")
 click('bindprofile');wait("!!r.querySelector('[data-act=cancellogin]')")
 click('cancellogin');wait("!!r.querySelector('[data-act=addaccount]')")
 js("r.querySelector('[name=shop]').value='2';return true")
 click('addaccount');wait("!!r.querySelector('[data-act=checklogin]') && r.textContent.includes('独立配置 3')")
 click('reopenlogin');wait("r.textContent.includes('请在新窗口登录')")
 click('checklogin');wait("r.textContent.includes('test_3') && r.textContent.includes('第三测试店') && !!r.querySelector('[data-act=addaccount]')")
 assert js("return r.querySelectorAll('.split .panel').length===3 && r.querySelector('.split .panel:last-child').textContent.includes('第三测试店')")
 print("isolated login, cancel, reopen, verified binding OK",flush=True)
 click('nav:0');wait("r.querySelectorAll('.target').length===3")
 click("nav:2");wait("!!r.querySelector('[data-act=goods]')")
 click("goods");wait("!!r.querySelector('textarea[name=catalog]')")
 lines="\n".join(f"T{i}\t测试{i}\t蓝色\t{200000+i}\thttps://example.org/{200000+i}\t{i}" for i in range(65))
 js("r.querySelector('textarea[name=catalog]').value+="+json.dumps(lines)+";return true")
 click("paste");wait("r.querySelectorAll('.mini').length===30")
 for amount in [30,5]:
  js("Array.from(r.querySelectorAll('button')).find(b=>b.textContent==='下一页').click();return true")
  wait("r.querySelectorAll('.mini').length==="+str(amount))
 print("PASS added shop and account, 65 products in 3 pages",flush=True)

 click('shop:1');wait("r.querySelector('[data-act=\"shop:1\"]').classList.contains('primary')")
 click('template');wait("r.textContent.includes('模板已保存到')")
 saved=store/'AIXKOM商品导入模板.xlsx'
 assert saved.read_bytes()==Path('src-tauri/src/douyin_publish/catalog.xlsx').read_bytes()
 print("PASS saved Excel catalog template",flush=True)
 if fixture:=os.environ.get('AIXKOM_CATALOG_FIXTURE'):
  saved.write_bytes(Path(fixture).read_bytes())
  click('catalog');wait("r.querySelectorAll('.mini').length===3&&r.textContent.includes('0012345678901234567')")
  with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
   products=[json.loads(body) for body, in db.execute("select body from products")]
  assert {(p["sku"],p["id"],p["sales"]) for p in products if p["shop"]==1}=={
    ("J105","1234567890123456789",1280),("J105","1234567890123456790",632),("00057","0012345678901234567",0)}
  assert len(products)==69
  print("PASS Excel roundtrip, separate stores, blank style, long IDs, multiple listings and leading zeros",flush=True)

  def shelf(ids,sales,tab):
   return {"complete":True,"total":len(ids),"items":[{"id":p,"sales":n,"text":"商品 ID:"+p,"codes":[]} for p,n in zip(ids,sales)]}
  def mock_shop(online,offline,login=False,shop="6000123"):
   (store/'merchant-1.json').write_text(json.dumps({"error":"expired"} if login else {"shop":{"id":shop,"name":"测试男装旗舰店"},"on":online,"off":offline}))
  def config():
   with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
    return json.loads(db.execute("select body from settings").fetchone()[0])["checks"]["1"]
  def result():
   with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
    return {p["id"]:p for p in (json.loads(body) for body, in db.execute("select body from products"))}
  p1,p2,p3="1234567890123456789","1234567890123456790","0012345678901234567"
  mock_shop(shelf([p1],["3560"],"on"),shelf([p2],[None],"off"))
  click('newshopprofile');wait("!!r.querySelector('[data-act=cancelshop]')&&r.textContent.includes('Profile 4')")
  assert config()['pending']=='Profile 4'
  click('cancelshop');wait("!!r.querySelector('[data-act=shopprofiles]')")
  click('shopprofiles');wait("!!r.querySelector('[name=shopProfile]')")
  js("r.querySelector('[name=shopProfile]').value='Profile 7';return true")
  click('bindshop');wait("!!r.querySelector('[data-act=cancelshop]')&&r.textContent.includes('Profile 7')")
  click('syncshop');wait("r.textContent.includes('已售 3560')&&r.textContent.includes('已下架 1')&&r.textContent.includes('待核实 1')")
  assert config()['profile']=='Profile 7' and config()['merchant_id']=='6000123' and config()['enabled']
  rows=result()
  mock_shop(None,None,shop="8888888")
  click('shopprofiles');wait("!!r.querySelector('[name=shopProfile]')")
  click('bindshop');wait("!!r.querySelector('[data-act=cancelshop]')")
  click('syncshop');wait("r.textContent.includes('店铺 ID 不匹配')")
  assert config()['profile']=='Profile 7' and config()['merchant_id']=='6000123' and result()==rows
  click('cancelshop');wait("!!r.querySelector('[data-act=daily]')")
  assert rows[p1]['sales']==3560 and rows[p2]['stock']['state']=='已下架' and rows[p2]['sales']==632 and rows[p3]['stock']['state']=='待核实'
  assert rows["123456"]["sales"]==99 and not rows["123456"]["stock"]["state"]
  click('daily');wait("r.textContent.includes('开启每日同步')")
  click('daily');wait("r.textContent.includes('暂停每日同步')")
  mock_shop(None,None,True)
  click('syncshop');wait("r.textContent.includes('暂停本店挂车')")
  incident=config()['incident']
  assert result()==rows and incident
  click('syncshop');wait("r.textContent.includes('暂停本店挂车')&&!r.querySelector('[data-act=syncshop]').disabled")
  assert config()['incident']==incident
  mock_shop(shelf([p1,p2],["3670","4210"],"on"),shelf([],[],"off"))
  click('syncshop');wait("r.textContent.includes('已售 4210')&&r.textContent.includes('在售 2')")
  assert result()[p2]['stock']['state']=='在售' and not config()['incident']
  assert rows[p1]["sku"]=="J105" and not rows[p1]["stock"]["from_shop"]
  js("r.querySelector('[name=storeName]').value='空库测试店';return true")
  click('addshop');wait("!!r.querySelector('[data-act=\"shop:3\"]')")
  click('shop:3');wait("!!r.querySelector('[data-act=newshopprofile]')")
  click('shopprofiles');wait("!!r.querySelector('[name=shopProfile]')&&r.textContent.includes('已关联 测试男装旗舰店')")
  js("r.querySelector('[name=shopProfile]').value='Profile 7';return true")
  click('bindshop');wait("!!r.querySelector('[data-act=syncshop]')&&r.textContent.includes('共用登录')")
  items=[{"id":str(800001+j),"text":"短款夹克 ID:"+str(800001+j),"codes":["00057"] if j<2 else [],"sales":str(101+j) if j<2 else None} for j in range(3)]
  items[0]["link"]="https://haohuo.jinritemai.com/ecommerce/trade/detail/index.html?id=800001"
  def snapshot(total=3):
   (store/'merchant-3.json').write_text(json.dumps({"shop":{"id":"6000129","name":"空库测试店"},"on":{"complete":True,"total":total,"items":items}}))
  snapshot()
  click('syncshop');wait("r.textContent.includes('新增 3') && r.textContent.includes('缺货号') && r.textContent.includes('销量未提供') && r.textContent.includes('按 ID 生成')")
  before=result()
  assert before["800001"]["url"]==items[0]["link"] and before["800002"]["url"].endswith("id=800002")
  assert before["800001"]["sku"]==before["800002"]["sku"]=="00057" and before["800003"]["sku"]==""
  assert before["800001"]["name"]=="短款夹克" and before["800001"]["stock"]["from_shop"]
  items[1]["sales"]="219"
  snapshot(4)
  click('syncshop');wait("r.textContent.includes('列表不完整')")
  assert result()==before
  snapshot()
  click('syncshop');wait("r.textContent.includes('新增 0') && r.textContent.includes('已售 219')")
  assert len(result())==len(before)
  js("r.querySelector('[name=sku_800003]').value='00x7';return true")
  click('localsku:800003');wait("r.textContent.includes('本地货号已保存')")
  click('syncshop');wait("!r.querySelector('[data-act=syncshop]').disabled && !r.textContent.includes('1 条缺货号')")
  assert result()["800003"]["sku"]=="00X7"
  click('syncprofile');wait("r.textContent.includes('本轮同步 2/2 家') && r.textContent.includes('已核对原店')")
  assert result()["800003"]["sku"]=="00X7"
  assert result()[p2]["sales"]==4210
  print("PASS shared Profile 7, separate merchants, manual local SKU persists",flush=True)
  print("PASS empty shop to full catalog, missing fields, exact link, partial rejection, idempotent refresh",flush=True)
  print("PASS isolated shop login, daily toggle, sales, off and relist, failed login and store isolation",flush=True)

if os.environ.get("AIXKOM_CATALOG_FIXTURE"):
 with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
  assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
  harness.wait_until(lambda:page.click("抖音发布"))
  wait("!!r.querySelector('.target')")
  click('nav:2');wait("!!r.querySelector('[data-act=goods]')")
  click('shop:1');wait("r.textContent.includes('已售 4210')&&r.textContent.includes('暂停每日同步')")
  print("PASS persisted shop binding, schedule and sales after restart",flush=True)

if os.environ.get("AIXKOM_CATALOG_FIXTURE"):
 with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
  row=videos()[0]
  row.update(title="",tags="",cart="",voice="我觉得过冬都够了",kind=1,attach=False,custom_attach=True,risks=["过冬都够了"],processed=True,error="")
  db.execute("update videos set body=? where id=?",(json.dumps(row,ensure_ascii=False),str(row['id'])))
  db.commit()
 with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
  assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
  harness.wait_until(lambda:page.click("抖音发布"))
  if len(sys.argv)>2:
   # The separate ASR fixture deliberately fails its offline audit. Keep the
   # batch blocked until the already reviewed fixture is selected.
   wait("!!r.querySelector('.speechNotice') && r.querySelector('.fillAI').disabled")
   click('check:'+str(row['id']))
  wait("r.querySelector('.speechNotice')?.textContent.includes('过冬都够了') && !r.querySelector('.fillAI').disabled")
  js("r.querySelector('.speechNotice button').click();return true")
  wait("r.querySelector('[name=voiceReview]')?.value==='0'")
  js("r.querySelector('[name=voiceReview]').value='1';return true")
  click('saveedit')
  wait("!r.querySelector('.dialog')&&!r.querySelector('.speechNotice')")
  assert videos()[0]['voice_reviewed'] and videos()[0]['risks']==['过冬都够了'] and not videos()[0]['confirmed']
  print('PASS draft enabled during advisory and review saves without scheduling',flush=True)

if os.environ.get('AIX_PLAYER_FIXTURE'):
 fixture=Path(os.environ['AIX_PLAYER_FIXTURE']).resolve(strict=True)
 with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
  row=videos()[0]
  row.update(path=str(fixture),stamp="",processed=True)
  db.execute("UPDATE videos SET body=? WHERE id=?",(json.dumps(row,ensure_ascii=False),str(row['id'])))
  db.commit()
 with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
  assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
  harness.wait_until(lambda:page.click("抖音发布"))
  wait("!!r.querySelector('.row [data-preview]')")
  selector='.row [data-preview="1"]'
  preview(selector)
  wait("r.querySelector('video').currentTime>0.3")
  assert js("const v=r.querySelector('video');v.currentTime=v.duration/2;return v.duration>1")
  wait("!r.querySelector('video').seeking && r.querySelector('video').currentTime>r.querySelector('video').duration/2+0.5")
  stop_preview()
  preview(selector)
  wait("r.querySelector('video').ended")
  print("PASS seek and cached playback",js("const v=r.querySelector('video'),q=v.getVideoPlaybackQuality();return [q.totalVideoFrames,q.droppedVideoFrames,v.currentTime]"),flush=True)
  stop_preview()
 print("cache",store,flush=True)

# Only the 615 s fixture has a known second speech window.
if len(sys.argv)<3 or voice.name!="跨段口播.mp4": sys.exit(0)
with contextlib.closing(sqlite3.connect(store/'plan.sqlite3')) as db:
 for row in videos():
  if row["path"]==str(voice):
   row["partial"]={"stamp":row["stamp"],"duration_ms":615000,"done":1,"text":"第一段已保存"}
   row.update(stamp="",voice="",processed=False,error="",backend="")
   db.execute("UPDATE videos SET body=? WHERE id=?",(json.dumps(row,ensure_ascii=False),str(row['id'])))
 db.commit()

with harness.launch(scratch,data,interactive=False) as (pid,hwnd,page):
 assert Path(page.invoke("app_info")["data_root"]).resolve()==data.resolve()
 harness.wait_until(lambda:page.click("抖音发布"))
 wait("!!r.querySelector('[data-act=scan]')")
 click('scan')
 harness.wait_until(finished,timeout=115)
 rows=[r for r in videos() if r["path"]==str(voice)]
 print('resume',[(r['voice'][:14],r['backend']) for r in rows],flush=True)
 assert len(rows)==2 and all(r["voice"].startswith("第一段已保存") and "夹克" in r["voice"] and not r["delivery"] for r in rows)
 print("RESUME PASS",flush=True)