// Offline regression of the bundled Ego script. No browser, network or files are submitted.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import vm from 'node:vm'
const embedded=name=>fs.readFileSync(new URL('../../src-tauri/src/douyin_publish/'+name+'.inc',import.meta.url),'utf8')
const bundle=prefix=>new vm.Script('(async()=>{'+prefix+'\n'+embedded('receipt')+'\n'+embedded('ego').replaceAll("await import('node:fs/promises')","fakeFS")+'\n})()')
const script=bundle('')
const restore=bundle(embedded('resume'))
const node=(innerText='',opts={})=>({innerText,getClientRects:()=>[{}],children:[],querySelector:()=>null,...opts})
async function run(o={}){
 const name='测试号',expected='test-shop',title='今日穿搭',tags=o.plan||'#冬季穿搭 #上身实拍'
 const time=o.time||'2099-03-24T09:00'
 const data={title,tags,time,len:23,productName:'外套原名',product:o.cart?'111122223333':null,cart:'测试外套',handle:expected,submit:!o.previewOnly,localDue:!!o.local}
 const attempts=[],changes=[]
 let tried=false,rejection='',choice=''
 const fakeFS={async writeFile(url,id){if(url.pathname.endsWith('/choice.tmp'))choice=id},async rename(){changes.push(choice)},async readFile(){return o.saveFailed?'':choice}}
 data.alternatives=Array.from({length:o.links||0},(_,i)=>({product:String(222233334444+i),productName:'外套备选'+i,url:'https://example.test/'+i}))
 data.skipOriginal=!!o.skip
 const field=node('',{value:o.title||''}),editor=node(o.content??'\u200b',{matches:()=>true,closest:()=>({contains:e=>!o.detached&&e===field})})
 const chips=o.chips||[]
 let pending=''
 editor.contains=()=>true
 editor.querySelectorAll=s=>s==='[data-mention="#"]'?chips.map(t=>node(t)):[]
 const date=node('',{type:'datetime-local',value:o.onTime?time:'2099-03-24T08:30',readOnly:!!o.locked})
 const search=node('',{placeholder:'商品ID',value:''}),short=node('')
 const link=node('',{value:''})
 const modal=node('',{value:'',closest:()=>node('编辑商品\n商品原标题\n'+(o.wrongTitle?'别的商品':data.productName)+'\n商品短标题*')})
 let linked=false, previewReads=0
 const buttons=['定时发布','下一步','确定'].map(t=>node(t))
 const doc={body:node('重新上传\n定时发布\n作品未见异常\n支持2小时后及14天内的定时发布。发布后如需修改时间，可前往作品管理修改\n'+(o.warning||'')),activeElement:null,
  querySelector:()=>editor,querySelectorAll(s){
   if(s==='video')return o.noVideo?[]:[node('',{duration:o.badVideo?19:23})]
   if(s==='input[type=file][accept*="video"]')return [{}]
   if(s.includes('tag-hash-view-name-')){
    const name=pending.slice(1)
    return [name+'公式',...(o.missing?[]:[name]),...(o.ambiguous?[name]:[])].map(t=>node(t,{previousElementSibling:node('#')}))
   }
   if(s.includes('作品标题'))return [field]
   if(s.includes('data-slate-editor'))return o.duplicate?[editor,editor]:[editor]
   if(s.includes('cart-general-'))return linked?[node(data.productName+'\n短标题:  '+(o.wrongShort?'不同':modal.value))]:[]
   if(s.includes('粘贴商品链接'))return log.includes('open')?[link]:[]
   if(s.startsWith('.semi-toast-content'))return rejection?[node(rejection)]:[]
   if(s.includes('请输入商品短标题'))return tried&&!rejection?[modal]:[]
   if(s==='button,label,span,div,a')return buttons
   if(s==='.semi-select [data-code="-11"]')return [node('位置')]
   if(s.includes('select-option'))return [node(o.current?'购物车':'商品')]
   if(s.includes('商品ID'))return [search]
   if(s.includes('商品标题'))return [short]
   if(s.startsWith('tr,'))return [node(o.wrongProduct?'888':data.product+(o.oldReject&&attempts.length===1?' 已下架':''),{querySelectorAll:()=>[{checked:false,disabled:o.oldReject&&attempts.length===1}]})]
   if(s==='input')return [date,search]
   if(s==='button')return [node('发布',{disabled:!!o.disabled})]
   if(s.startsWith('[role=dialog]'))return o.dialog?[node('核对')]:[]
   if(s.includes('日期和时间'))return []
   if(s.startsWith('[role=radio]'))return [{closest:()=>node(o.now?'立即发布':'定时发布')}]
   if(s.includes('avatar-box-')&&o.coverNames)return o.coverNames.map(t=>t==='placeholder'?node('***',{closest:s=>s.includes('occupy-position-')?{querySelector:()=>node(o.notDummy?'真标题':'************************')}:null}):node(t))
   if(s.includes('user-name-')&&o.videoNames)return o.videoNames.map(t=>node(t))
   if(s.includes('avatar-box-'))return o.conflict?[node('不同账号')]:[]
   if(s.includes('user-name-'))return [node('@'+(o.wrongNick?'其他号':name))]
   throw Error(s)
  }}
 const log=[]
 const page={
  async goto(){if(o.resume)log.push('navigated')},async waitForSelector(){},async snapshot(){},async setInputFiles(){if(o.resume)log.push('uploaded')},
  async waitForFunction(fn,a){if(!fn(a))throw Error('timeout')},
  async evaluate(fn,a){return fn(a)},
  async fill(s,v){log.push(v);if(s.includes('作品标题'))field.value=v
   else if(s.includes('datetime'))date.value=v
   else if(s.includes('粘贴商品链接')){link.value=o.wrongLink?v.slice(0,-1):v;tried=false;if(!o.stale)rejection=''}
   else if(s.includes('请输入商品短标题'))modal.value=v
   else if(s.includes('商品ID')){attempts.push(v);doc.body.innerText+='\n'+v}
   else if(s.includes('商品标题'))doc.body.innerText+='\n'+v
  },
  async click(s){if(s.includes('data-slate-editor'))doc.activeElement=editor
   if(s.includes('tag-hash-view-name-')){
    assert.ok(s.endsWith('="'+pending.slice(1)+'"]'))
    if(!o.noChip)chips.push(o.wrongChip?pending+'相似':pending)
    if(o.lostFocus)doc.activeElement=null
    pending=''
   }
   if(s.includes('semi-select'))buttons.push(node(o.current?'购物车':'商品'))
   if(s==='text="购物车"')log.push('open')
   if(s==='text="添加链接"'){
    tried=true
    rejection=o.reject?.[attempts.length]||''
    attempts.push(link.value.split('id=')[1])
    if(o.limit)doc.body.innerText+='\n达到上限'
    if(o.unexpectedCard)linked=true
   }
   if(s.includes('完成编辑')){linked=true;doc.body.innerText+='\n已添加商品（'+(o.two?'2':'1')+'）'}
   if(s==='loc=role:button[name="发布"]'){log.push('simulated');if(o.clickLost)throw Error('no result');if(!o.noReceipt)doc.body.innerText+='\n'+(o.local?'发布成功':'定时发布成功')}
  },
  keyboard:{async press(){},async insertText(v){log.push(v);pending=v;editor.innerText+=' '+(o.truncated?v.slice(0,-1):v)+'\u200b'}}
 }
 const coverLog=[]
 if(o.cover){
  data.cover='offline.jpg'
  data.coverRgb=Array(18*24*3).fill(100)
  const picture=node('',{complete:true,naturalWidth:1078,naturalHeight:1440,width:93,height:126,getBoundingClientRect:()=>({width:93})})
  const card=node('竖封面3:4',{getBoundingClientRect:()=>({width:90}),querySelector:()=>picture})
  const upload={parentElement:{parentElement:{innerText:'上传封面'}},closest:()=>node('竖封面预览（3:4）')}
  let editing=false,optional=false,saved=!!o.resume,video=!o.resume,previewed=false,reads=0
  const query=doc.querySelectorAll.bind(doc)
  doc.evaluate=s=>({snapshotLength:s.includes('coverControl-')&&!o.twoControls?1:2})
  doc.querySelectorAll=s=>{
   if(s.includes('semi-upload-hidden-input'))return o.twoUpload?[upload,upload]:[upload]
   if(s.includes('canvas.lower-canvas'))return editing&&previewed?[picture]:[]
   if(s.includes('coverControl-'))return saved?[card]:[]
   if(s.includes('avatar-box-')&&!video&&o.appears){
    previewReads++
    return previewReads<o.appears?[]:[node(o.lateConflict?'其他账号':name)]
   }
   if(s.includes('avatar-box-')&&!video&&o.coverNames)return query(s)
   if(s.includes('avatar-box-')&&!video)return o.missingAuthor?[]:[node(o.wrongNick?'其他账号':name)]
   if(s.includes('user-name-')&&!video&&!o.videoNames)return []
   if(s==='button'&&optional)return [node('暂不设置')]
   return query(s)
  }
  doc.createElement=()=>({getContext:()=>({drawImage(){},getImageData(){
   const mismatch=editing?o.badPreview:o.badSaved||o.lostCover&&reads++>0
   return {data:Array.from({length:18*24*4},(_,i)=>i%4===3?255:mismatch?20:100)}
  }})})
  const close=()=>{editing=false;optional=false;saved=true;video=false;doc.body.innerText='定时发布\n作品未见异常'+(linked?'\n已添加商品（1）':'')+(o.warning||'')}
  const click=page.click.bind(page)
  page.click=async s=>{
   if(s.includes('coverControl-')){editing=true;doc.body.innerText+='竖封面预览（3:4）';coverLog.push('open')}
   else if(s.includes('="完成"')){
    coverLog.push('save')
    if(o.noPrompt)close()
    else {optional=true;doc.body.innerText+='设置横封面获更多流量'}
   }else if(s.includes('暂不设置')){coverLog.push('skip');close()}
   else if(s.includes('预览视频')){coverLog.push('video');video=true}
   else await click(s)
  }
  page.setInputFiles=async(s,paths)=>{
   if(s.includes('image')){
    assert.ok(s.includes('selectArea-')&&s.includes('.semi-upload-hidden-input['))
    assert.deepEqual([...paths],['offline.jpg'])
    previewed=true;coverLog.push('upload')
   }
  }
 }
 if(o.resume){
  data.resume='existing'
  if(o.early){data.early=true}
  else {
  field.value=o.changed?'别的文案':title
  editor.innerText=tags
  chips.push(...tags.split(' '))
  if(o.cart){linked=true;modal.value=data.cart;doc.body.innerText+='\n已添加商品（1）'}
  }
 }
 const location={origin:'https://creator.douyin.com',pathname:'/creator-micro/content/post/video'}
 let receipts=0
 const task={async handOff(){if(o.redirect)log.push('handed-off')},async newPage(){
  if(o.lostLater)chips.pop()
  let manage=false,fresh=false
  return {async goto(url){manage=url.endsWith('/manage');fresh=true},async waitForFunction(){},
   async events(){
    if(!manage||!fresh||!log.includes('simulated'))return []
    fresh=false
    receipts++
    if(!o.inList||receipts<(o.after||1))return []
    return [1,2,3].map(i=>({method:'Network.responseReceived',params:{requestId:i,response:{url:'https://creator.douyin.com/janus/douyin/creator/pc/work_list'}}}))
   },
   async cdp(method,{requestId}){
    assert.equal(method,'Network.getResponseBody')
    const epoch=Date.parse(time+':00+08:00')/1000
    const work={aweme_id:'7000000000000000010',author:{unique_id:o.other?'other':expected},desc:title+' '+tags,
      timer:o.local?null:{public_time:epoch+(o.late?60:0)},status_value:o.local?102:140,create_time:epoch+10,
      video:{duration:o.evidence?(o.duration||22334):0},status:{is_delete:!!o.deleted,with_goods:o.evidence&&!o.noGoods},anchor_info:!o.cart||requestId<3?{}:{title_v1:'购物',product_id:o.noProduct?undefined:o.wrongProduct?'99999999999':data.product,name:o.wrongAnchor?'其他':data.cart}}
    const items=o.multi?[work,{...work,aweme_id:'7000000000000000011'}]:[work]
    return {body:JSON.stringify({status_code:0,aweme_list:items})}
   },
   async evaluate(fn,a){
    if(!manage){
     const original=doc.body.innerText
     doc.body.innerText=(o.otherHomeNick?'其他号':name)+'\n抖音号：'+(o.wrongAccount?'other':expected)
      +(o.secondHandle?'\n另一个人\n抖音号：other':'')+(o.login?'\n扫码登录':'')
     try{return fn(a)}finally{doc.body.innerText=original}
    }
    const saved=doc.querySelectorAll
    const shownTime=time.replace('-','年').replace('-','月').replace('T','日 ')
    location.pathname='/creator-micro/content/manage'
    doc.querySelectorAll=()=>o.noList?[]:[node(o.existing||o.inList&&log.includes('simulated')?
     (o.evidence?'00:22\n':'')+'定时发布\n'+shownTime+'\n'+title+tags:o.slot?'定时发布\n'+shownTime+'\n其他作品':'2099年03月23日 10:00\n前一条作品')]
    try{return fn(a)}finally{location.pathname='/creator-micro/content/post/video';doc.querySelectorAll=saved}
   },async close(){}}
 }}
 let result
 const taskName='existing'
 const originalNew=task.newPage.bind(task)
 let first=true
 task.newPage=async()=>{
  if(!first||!o.resume)return originalNew()
  first=false
  return {async goto(){},async waitForFunction(){},async evaluate(){return {handle:o.badHandle?'other':expected,nickname:name}},async close(){}}
 }
 task.tabs=async()=>[{label:'p1',url:'https://creator.douyin.com/creator-micro/content/'+(o.otherTab?'manage':'post/video')}]
 task.page=()=>page
 const evaluate=page.evaluate.bind(page)
 page.evaluate=async(fn,...args)=>{
  if(o.redirect && log.includes('simulated') && fn.toString().includes('creator-work-card-')){
   const document={body:{innerText:o.verification?'安全验证':'作品管理'},querySelector:()=>node('作品'),querySelectorAll:()=>[]}
   return vm.runInNewContext('('+fn.toString()+')()',{document,location:{origin:'https://creator.douyin.com',pathname:'/creator-micro/content/manage'}})
  }
  return evaluate(fn,...args)
 }
 const reply=value=>{result=value}
 const env=o.resume?{taskName,console:{log:s=>reply(JSON.parse(s.slice('AIX_RESULT='.length)))},
  listTaskSpaces:async()=>o.closed?[]:[{name:taskName,ownership:o.kept?'user':'agentDelegatedToUser'}],claimTaskSpace:async()=>task,takeOverTaskSpace:async()=>task}
  :{identity:{ok:true,handle:expected,nickname:name},page,task,reply}
 await (o.resume?restore:script).runInNewContext({Date:{parse:Date.parse,now:()=>o.delay===undefined?Date.now():Date.parse(time)+o.delay},URL,Buffer,stepFile:new URL('file:///tmp/step'),fakeFS,setTimeout:fn=>fn(),data,expected,...env,document:doc,XPathResult:{ORDERED_NODE_SNAPSHOT_TYPE:7},getSelection:()=>({isCollapsed:true,focusNode:editor}),getComputedStyle:()=>({visibility:'visible'}),location})
 return {attempts,changes,log,coverLog,receipts,resultPage:result.resultPage,keep:result.keep,cartIdMissing:result.cartIdMissing,productId:result.productId,workId:result.workId,status:result.status,resumable:result.resumable}
}
const info='\n点击发布后，如作品还在上传中，请勿关闭页面，等待上传发布完成。\nHi，我是发文助手，可以帮助你在发布前，检测作品问题，提出优化建议，降低违规风险。\n'
{
 const first='111122223333',second='222233334444',third='222233334445'
 const base={cart:true,current:true,links:2,reject:['该商品已下架']}
 for(const [o,expected] of [[{},[first,second]],[{reject:['商品链接无效','此商品暂时不支持推广']},[first,second,third]],[{reject:[],skip:true},[second]],[{oldReject:true,current:false},[first,second]]]){
  const r=await run({...base,...o})
  assert.deepEqual(r.attempts,expected,r.status)
  assert.deepEqual(r.changes,[expected.at(-1)],r.status)
  assert.equal(r.log.filter(t=>t==='simulated').length,1,r.status)
 }
 for(const o of [{links:0},{limit:true},{reject:['网络超时']},{reject:['需要登录']},{reject:['账号权限不足，该商品无法添加']},{unexpectedCard:true},{saveFailed:true},{wrongTitle:true},{wrongShort:true},{stale:true},{reject:['商品已下架','商品已售罄','商品已下架']}]){
  const r=await run({...base,...o})
  assert.ok(!r.log.includes('simulated'),JSON.stringify(o))
  if(o.limit||o.unexpectedCard||o.stale||o.reject?.length===1)assert.equal(r.attempts.length,1)
 }
 console.log('PASS same SKU alternatives, explicit rejections, disabled ID, persistence, no downgrade on ambiguous cart')
}
for(const cart of [false,true]){
 const retry=await run({cart,current:true,cover:true,early:true,resume:true})
 assert.equal(retry.status,'平台提示定时成功',retry.status)
 assert.ok(!retry.log.includes('uploaded')&&!retry.log.includes('navigated'))
}
for(const o of [{noVideo:true},{badVideo:true}]){
 const r=await run(o)
 assert.ok(!r.log.length&&r.status.includes('等待视频上传完成'))
}
for(const warning of ['取消上传','已上传： 34.1MB/64.7MB','上传过程中请不要删除/移动文件','上传中 50%','视频处理中','上传失败','作品存在违规风险','安全验证','正在上传']){
 const check=await run({warning:info+warning})
 assert.ok(!check.log.includes('simulated')&&check.status.includes('未点击发布'),warning)
}
for(const o of [{warning:info},{warning:info,cart:true,current:true},{},{content:'\ufeff\n'},{cart:true},{cart:true,current:true},{title:'今日穿搭',content:'#冬季穿搭 #上身实拍',chips:['#冬季穿搭','#上身实拍']}]){
 const {log,status}=await run(o)
 assert.equal(status,'平台提示定时成功',status)
 assert.equal(log.filter(t=>t==='simulated').length,1)
 if(!o.title)assert.deepEqual(log.slice(0,3),['今日穿搭','#冬季穿搭','#上身实拍'])
 else assert.equal(log.length,2)
}
for(const o of [{title:'旧标题'},{missing:true},{ambiguous:true},{noChip:true},{wrongChip:true},{lostFocus:true},{lostLater:true},
 {title:'今日穿搭',content:'#冬季穿搭 #上身实拍',chips:['#上身实拍']},
 {title:'今日穿搭',content:'#冬季穿搭 #上身实拍',chips:['#上身实拍','#冬季穿搭']},
 {plan:'#重复 #重复'},{plan:'#一 #二 #三 #四 #五 #六'},{content:'已有草稿'},{duplicate:true},{detached:true},{warning:'作品需修改'},
 {cart:true,current:true,wrongTitle:true},{cart:true,current:true,wrongLink:true},
 {cart:true,current:true,wrongShort:true},{cart:true,current:true,two:true},{truncated:true},{now:true},{warning:'账号异常'},{wrongAccount:true},{wrongNick:true},{cart:true,wrongProduct:true}]){
 const {log,status}=await run(o)
 assert.ok(!log.includes('simulated')&&status.includes('未点击发布'),JSON.stringify(o))
 if(o.title||o.content||o.duplicate)assert.equal(log.length,0)
}
assert.equal((await run({noReceipt:true})).status,'发布结果待核对，请勿重复提交')
const plan='#冬季穿搭 #轻薄羽绒服 #连帽外套 #abc男装 #男装穿搭'
const five=await run({plan,current:true,cart:true})
assert.equal(five.status,'平台提示定时成功')
assert.deepEqual(five.log.slice(1,6),plan.split(' '))
for(const noPrompt of [false,true]){
 const r=await run({cover:true,noPrompt})
 assert.equal(r.status,'平台提示定时成功',r.status)
 assert.deepEqual(r.coverLog,['open','upload','save',...(noPrompt?[]:['skip'])])
}
for(const key of ['twoControls','twoUpload','badPreview','badSaved','lostCover']){
 const r=await run({cover:true,[key]:true})
 assert.ok(!r.log.includes('simulated')&&r.status.includes('未点击发布'),key)
 if(key==='badPreview')assert.ok(!r.coverLog.includes('save'))
 if(key.startsWith('two'))assert.ok(!r.coverLog.includes('upload'))
}
for(const o of [{cover:true,wrongNick:true},{cover:true,missingAuthor:true,wrongAccount:true},{conflict:true}]){
 const r=await run(o)
 assert.ok(!r.log.includes('simulated')&&r.status.includes('未点击发布'))
}
for(const o of [{},{cart:true},{cart:true,inList:true,noReceipt:true}]){
 const r=await run({cover:true,resume:true,...o})
 assert.equal(r.status,o.inList?'作品管理已确认':'平台提示定时成功',r.status)
 assert.deepEqual(r.log,['2099-03-24T09:00','simulated'])
 assert.deepEqual(r.coverLog,[])
}
for(const o of [{badHandle:true},{closed:true},{otherTab:true},{existing:true},{noList:true},{slot:true},{changed:true},{cart:true,wrongShort:true},{wrongAccount:true},{badSaved:true}]){
 const r=await run({cover:true,resume:true,...o})
 assert.ok(r.status.includes('未点击发布')&&!r.log.some(t=>['simulated','navigated','uploaded'].includes(t)),JSON.stringify(o))
}
const stopped=await run({cover:true,noReceipt:true})
assert.equal(stopped.resumable,false)
assert.equal(stopped.log.filter(x=>x==='simulated').length,1)
assert.equal((await run({cover:true,wrongAccount:true})).resumable,true)
for(const o of [
 {videoNames:['@测试号','@测试号']},
 {cover:true,coverNames:['测试号','测试号']},
 {cover:true,cart:true,resume:true,coverNames:['测试号','测试号'],videoNames:['@测试号','@测试号']},
 {cover:true,cart:true,resume:true,coverNames:[' 测试号 ','测试号\u200b','\ufeff测试号']},
]){
 const r=await run(o)
 assert.equal(r.status,'平台提示定时成功',r.status)
 assert.equal(r.log.filter(t=>t==='simulated').length,1)
 if(o.resume)assert.deepEqual(r.log,['2099-03-24T09:00','simulated'])
}
for(const o of [
 {videoNames:['@测试号','@其他号']},{coverNames:['测试号','另一个账号']},
 {coverNames:['测试号','测试号'],videoNames:['@别的号']},
 {coverNames:['其他号','其他号']},{coverNames:['测试号','测试 号']},
 {coverNames:['测试号','测试号'],wrongAccount:true},{coverNames:['测试号','测试号'],badHandle:true},
 {coverNames:['测试号','测试号'],existing:true},{coverNames:['测试号','测试号'],changed:true},
 {coverNames:['测试号','测试号'],wrongShort:true},
]){
 const r=await run({cover:true,cart:true,resume:true,...o})
 assert.ok(r.status.includes('未点击发布')&&!r.log.some(t=>['simulated','navigated','uploaded'].includes(t)),JSON.stringify(o))
}
const afternoon={time:'2099-12-24T15:00',cart:true,resume:true,cover:true,locked:true,coverNames:['测试号','测试号']}
const prepared=await run({...afternoon,onTime:true})
assert.deepEqual(prepared.log,['simulated'])
assert.equal(prepared.status,'平台提示定时成功')
const locked=await run(afternoon)
assert.ok(locked.status.includes('定时时间已锁定')&&locked.resumable)
assert.deepEqual(locked.log,[])
const wrong=await run({...afternoon,onTime:true,badHandle:true})
assert.ok(wrong.status.includes('未能确认原草稿的抖音号')&&wrong.resumable)
assert.deepEqual(wrong.log,[])
const original={...afternoon,onTime:true,kept:true,plan,coverNames:['测试号',...Array(5).fill('placeholder')]}
assert.deepEqual((await run(original)).log,['simulated'])
for(const change of [{notDummy:true},{coverNames:['placeholder'],wrongAccount:true},{coverNames:['测试号','***']},{dialog:true},{disabled:true},{previewOnly:true},{existing:true},{delay:-6500000}]){
 const x=await run({...original,...change})
 assert.equal(x.log.includes('simulated'),false,JSON.stringify(change))
}
for(const mix of [{},{current:true,cart:true,cover:true,plan},{...original}]){
 const x=await run({...mix,local:true,now:true,delay:0})
 assert.equal(x.status,'平台提示发布成功',x.status)
 assert.equal(x.log.filter(t=>t==='simulated').length,1)
}
for(const mix of [{local:true,now:true,delay:-5000},{local:true,now:true,delay:300001},{local:true,delay:1},{existing:true},{slot:true}]){
 assert.equal((await run(mix)).log.includes('simulated'),false)
}
const complete=await run({cart:true,current:true,cover:true,plan})
assert.equal(complete.status,'平台提示定时成功',complete.status)
assert.deepEqual(complete.coverLog,['open','upload','save','skip'])
assert.equal(complete.log.filter(t=>t==='simulated').length,1)
// A completed cover grid on the previous item must not be a prerequisite
// for the next item. Both fresh and kept drafts verify the live handle.
const evening={time:'2099-12-24T18:00',cover:true,current:true,cart:true,plan,missingAuthor:true}
for(const job of [original,evening,{...evening,resume:true,kept:true,onTime:true},
 {...evening,appears:3},{...evening,coverNames:Array(5).fill('placeholder')}]){
 const r=await run(job)
 assert.equal(r.status,'平台提示定时成功',r.status)
 assert.equal(r.log.filter(v=>v==='simulated').length,1)
 if(job.resume)assert.deepEqual(r.log,['simulated'])
}
for(const resume of [true,false])for(const failure of [
 {secondHandle:true},{login:true},{wrongAccount:true},{otherHomeNick:true},
 {appears:3,lateConflict:true},{appears:2,lateConflict:true},{dialog:true},{disabled:true},
 {wrongShort:true},{existing:true},{lostCover:true},{badSaved:true},{slot:true}
]){
 const r=await run({...evening,resume,...failure})
 assert.ok(!r.log.includes('simulated'),JSON.stringify({resume,failure,status:r.status}))
}
console.log('PASS 15:00 then 18:00 missing/delayed previews, resume, late conflicts, ambiguous identity')
for(const o of [{clickLost:true},{noReceipt:true,after:3},{clickLost:true,resume:true,kept:true},{noReceipt:true,local:true,now:true,delay:0}]){
 const result=await run({...evening,inList:true,...o})
 assert.equal(result.status,'作品管理已确认',JSON.stringify(result))
 assert.equal(result.workId,'7000000000000000010')
 assert.equal(result.log.filter(s=>s==='simulated').length,1)
 assert.equal(result.receipts,o.after||1)
}
for(const o of [{wrongProduct:true},{noProduct:true},{other:true},{late:true},{multi:true},{wrongAnchor:true},{deleted:true},{after:4}]){
 const result=await run({...evening,inList:true,noReceipt:true,...o})
 assert.equal(result.status,'发布结果待核对，请勿重复提交',JSON.stringify({o,result}))
 assert.equal(result.log.filter(s=>s==='simulated').length,1)
}
console.log('PASS automatic receipts on lost click, delayed work and local publish. Conflicting IDs, time, cart and account blocked')
{
 const options={...evening,inList:true,noReceipt:true,noProduct:true,evidence:true}
 const proof=await run(options)
 assert.equal(proof.status,'作品管理已确认')
 assert.equal(proof.cartIdMissing,true)
 assert.equal(proof.productId,undefined)
 assert.equal(proof.log.filter(s=>s==='simulated').length,1)
 for(const invalid of [{noGoods:true},{duration:45000},{deleted:true},{wrongAnchor:true},{other:true},{multi:true},{wrongProduct:true,noProduct:false}]){
  const r=await run({...options,...invalid})
  assert.equal(r.status,'发布结果待核对，请勿重复提交',JSON.stringify(invalid))
  assert.equal(r.log.filter(s=>s==='simulated').length,1)
 }
 console.log('PASS scheduled cart proof without inferred product ID, guarded by duration, anchor, goods, status, identity and uniqueness')
}
const lost=await run({clickLost:true})
assert.equal(lost.status,'发布结果待核对，请勿重复提交')
assert.equal(lost.log.filter(x=>x==='simulated').length,1)
console.log('PASS actual six-tile layout, kept editor, modal, duplicate, deadline, local and ambiguous click')
console.log('PASS 15:00 resume with locked time, mismatched time and wrong handle')
console.log('PASS repeated and conflicting author labels, fresh and resumed editors')
console.log('PASS editor, both previews, resume, duplicate and receipt guards (offline)')

for(const verification of [true,false]){
 const row=await run({clickLost:true,redirect:true,verification})
 assert.equal(row.status,'发布结果待核对，请勿重复提交')
 assert.equal(row.log.includes('handed-off'),verification)
 assert.equal(!!row.keep,verification)
 assert.equal(!!row.resultPage,!verification)
 assert.equal(row.log.filter(v=>v==='simulated').length,1)
}
for(const ownership of ['agent','user','agentDelegatedToUser']){
 for(const keepDraft of [true,false]){
  let closed=null
  await vm.runInNewContext('(async()=>{'+embedded('finish')+'})()',{
   taskName:'A',keepDraft,listTaskSpaces:async()=>[{name:'A',ownership}],
   useTaskSpace:async()=>({tabs:async()=>[{label:'p1',openedBy:'agent'},{label:'p2',openedBy:'agent',url:'/content/post/video'},{label:'p3',openedBy:'unknown'}],
   finish:async({keep})=>{closed=[...keep]}})
  })
  assert.deepEqual(closed,ownership==='agent'?(keepDraft?['p1','p2']:['p2']):null)
 }
}
{
 const expected='shop_a'
 const plans=['06','09','12'].map((h,i)=>({handle:expected,key:String(i),title:'上衣'+i,tags:'#冬季',time:'2099-03-24T'+h+':00'}))
 let visits=0,reads=0
 const page={
  async goto(){visits++}, async waitForFunction(){},
  async evaluate(){return plans.map(p=>'定时发布\n'+p.time.slice(0,10).replace('-','年').replace('-','月')+'日 '+p.time.slice(11)+'\n'+p.title+p.tags)},
  async events(){return [{method:'Network.responseReceived',params:{requestId:1,response:{url:'https://creator.douyin.com/janus/douyin/creator/pc/work_list'}}}]},
  async cdp(){
   reads++
   return {body:JSON.stringify({status_code:0,aweme_list:plans.map((p,i)=>({aweme_id:'123450'+i,desc:p.title+p.tags,
     timer:{public_time:Date.parse(p.time+':00+08:00')/1000},author:{unique_id:expected},status:{},status_value:i===1?141:140}))})}
  }
 }
 const results=await vm.runInNewContext('(async()=>{'+embedded('receipt')+';return receiptBatch(page,plans,expected)})()',{page,plans,expected,URL,Buffer})
 assert.equal(visits,1);assert.equal(reads,1)
 assert.deepEqual([...results].map(x=>x.key),['0','2'])
}
for(const parts of [['identity','cart_scan','portrait'],['identity','receipt','ego'],['resume','receipt','ego']]){
 new vm.Script('(async()=>{const taskName="a",index=0,expected=null,data={},stepFile=new URL("file:///stage");'+parts.map(embedded).join('\n')+'})()')
}
console.log('PASS one list per account, reviewing item skipped, result-only cleanup and takeover protections')
