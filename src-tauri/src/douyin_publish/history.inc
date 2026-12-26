
// Read only responses already loaded by the two signed-in work lists.
if(!identity.ok || identity.handle!==expected) reply(identity)
else {
 const rows=new Map(), links=new Map(), checks=new Map(), seenPosts=new Set()
 const id=v=>typeof v==='string' && /^\d{5,24}$/.test(v) ? v : Number.isSafeInteger(v)&&v>0 ? String(v) : ''
 const norm=v=>String(v||'').replace(/\s+/g,'').trim()
 const good=r=>checks.get(r.work)===2 && !r.blocked
 const recent=()=>[...rows.values()].filter(good).sort((a,b)=>b.time-a.time).slice(0,100)
 // A creator may still use their numeric Douyin handle. A custom handle always wins.
 const matchesAuthor=author=>{
  const unique=author?.unique_id
  if(unique!=null && unique!=='')return unique===expected || (Number.isSafeInteger(unique)&&unique>0&&String(unique)===expected)
  return /^\d+$/.test(expected) && id(author?.short_id)===expected
 }
 let listed=false, verified=false
 function ingest(body,creator){
  if(body.status_code!==0 || !Array.isArray(body.aweme_list))return
  if(creator)for(const x of body.items||[]){
   if(id(x.id)&&x.review?.status!==undefined)checks.set(id(x.id),x.review.status)
  }
  for(const a of body.aweme_list){
   const work=id(a.aweme_id)
   if(!work)continue
   if(creator){
    listed=true
    if(!matchesAuthor(a.author))continue
    verified=true
    if(!a.desc||!a.create_time)continue
    const s=a.status||{},time=Number(a.timer?.public_time||a.create_time)
    const blocked=!Number.isFinite(time)||time*1000>Date.now()||a.status_value!==102||s.is_delete||s.is_private||s.in_reviewing||s.is_prohibited||s.self_see||s.private_status!==0||a.risk_infos?.warn||a.is_pic_word||a.is_slides||a.images?.length||a.is_live_replay
    let cart=a.anchor_info?.title_v1==='购物'?a.anchor_info.name:''
    if(!cart||cart.length>10)cart=rows.get(work)?.cart||''
    rows.set(work,{work,time,caption:a.desc,cart,blocked:!!blocked})
   }else if(rows.has(work)&&norm(a.desc)===norm(rows.get(work).caption)){
    seenPosts.add(work)
    let goods
    try{goods=JSON.parse(a.anchor_info?.extra||'[]')}catch{continue}
    if(!Array.isArray(goods)||goods.length!==1)continue
    const g=goods[0], merchant=id(g.shop_id), product=id(g.product_id)
    if(!product||!merchant)continue
    links.set(work,{product,merchant,short:typeof g.elastic_title==='string'?g.elastic_title:''})
   }
  }
 }
 async function collect(creator){
  const base=creator?'https://creator.douyin.com':'https://www.douyin.com'
  const path=creator?'/janus/douyin/creator/pc/work_list':'/aweme/v1/web/aweme/post/'
  const selector=creator?'article[class*="creator-work-card-"]':'[data-e2e=user-post-list] a[href*="/video/"]'
  await page.events()
  await page.goto(base+(creator?'/creator-micro/content/manage':'/user/self'))
  await page.waitForSelector(selector,{timeout:16000})
  if(!creator && !await page.evaluate(handle=>document.body.innerText.split('\n').some(x=>x.replace(/\s/g,'')==='抖音号：'+handle||x.replace(/\s/g,'')==='抖音号:'+handle),expected))return
  const pending=new Set()
  for(let step=0;step<(creator?19:10);step++){
   for(const e of await page.events()){
    if(e.method!=='Network.responseReceived')continue
    const u=new URL(e.params.response.url)
    if(u.origin===base && u.pathname===path)pending.add(e.params.requestId)
   }
   for(const requestId of pending){
    const b=await page.cdp('Network.getResponseBody',{requestId}).catch(()=>null)
    if(!b)continue
    pending.delete(requestId)
    try{ingest(JSON.parse(b.base64Encoded?Buffer.from(b.body,'base64').toString():b.body),creator)}catch{}
   }
   if(creator?recent().length===100:(recent().every(r=>seenPosts.has(r.work))||seenPosts.size>=rows.size-2))break
   const before=await page.evaluate(sel=>{
    const items=document.querySelectorAll(sel), last=items[items.length-1]
    if(!last||/安全验证|验证码登录|扫码登录/.test(document.body.innerText))return ''
    const key=last.href||last.innerText.slice(0,80)
    last.scrollIntoView({block:'start'})
    return key
   },selector)
   if(!before)break
   const advanced=await page.waitForFunction(({sel,key})=>{
    const c=document.querySelectorAll(sel),last=c[c.length-1]
    return last&&(last.href||last.innerText.slice(0,80))!==key
   },{sel:selector,key:before},{timeout:5500}).catch(()=>false)
   if(!advanced)break
  }
 }
 try{
  await page.cdp('Network.enable',{})
  await collect(true)
  if(!recent().length){
   const reason=!listed?'未读到创作者中心的作品列表，请稍后重试':!verified?'作品作者与当前抖音号未能核对，请检查绑定账号':'没有找到审核通过且带文案的正常公开视频'
   reply({ok:false,status:reason+'，原有风格保留。'})
  }else{
   try{await collect(false)}catch{}
   const samples=recent().map(({work,time,caption,cart})=>{
    const g=links.get(work)||{}
    return {work,time,caption,cart:cart||(g.short?.length<=10?g.short:''),product:g.product||'',merchant:g.merchant||''}
   })
   reply({ok:true,handle:expected,rows:samples})
  }
 }catch{reply({ok:false,status:'读取创作者中心作品列表失败，请稍后重试或粘贴样本，原有风格保留。'})}
 finally{await page.cdp('Network.disable',{}).catch(()=>{})}
}
