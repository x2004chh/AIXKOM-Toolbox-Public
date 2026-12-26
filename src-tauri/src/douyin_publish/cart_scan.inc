// Read only the creator's own work-list responses. Do not load a publish page.
async function cartUsage(page, data) {
 const origin='https://creator.douyin.com', sel='article[class*="creator-work-card-"]'
 const seen=new Map(), pending=new Set()
 await page.events()
 await page.goto(origin+'/creator-micro/content/manage')
 await page.waitForFunction(sel=>!!document.querySelector(sel)||/暂无作品|暂无内容|暂无数据/.test(document.body.innerText),sel,{timeout:12000}).catch(()=>false)
 const state={complete:false,partial:false,received:false}
 for(let step=0;step<9;step++){
  const ok=await page.evaluate(()=>location.origin==='https://creator.douyin.com'&&location.pathname==='/creator-micro/content/manage'&&!/扫码登录|验证码登录|安全验证/.test(document.body.innerText))
  if(!ok)return null
  for(const e of await page.events()){
   if(e.method!=='Network.responseReceived')continue
   const u=new URL(e.params.response.url)
   if(u.origin===origin&&u.pathname==='/janus/douyin/creator/pc/work_list')pending.add(e.params.requestId)
  }
  for(const requestId of pending){
   const b=await page.cdp('Network.getResponseBody',{requestId}).catch(()=>null)
   if(!b)continue
   pending.delete(requestId)
   const doc=JSON.parse(b.base64Encoded?Buffer.from(b.body,'base64').toString():b.body)
   if(!readCartDocument(doc,data,seen,state))return null
  }
  if(state.complete&&!pending.size)break
  const last=await page.evaluate(sel=>{
   const item=[...document.querySelectorAll(sel)].at(-1)
   if(!item)return ''
   item.scrollIntoView({block:'start'})
   return item.innerText.slice(0,80)
  },sel)
  if(!last||!await page.waitForFunction(({sel,last})=>{
    const item=[...document.querySelectorAll(sel)].at(-1)
    return !!item&&item.innerText.slice(0,80)!==last
   },{sel,last},{timeout:3200}).catch(()=>false))break
 }
 if(!state.received)return null
 return {ok:true,complete:state.complete&&!state.partial&&!pending.size,items:[...seen.values()]}
}

// The verified receipt snapshot already holds the work-list response. Use it
// for quota only when it covers the period. Never use quota as proof of posting.
function readCartDocument(doc,data,seen,state){
   let old=0
   if(doc.status_code!==0||!Array.isArray(doc.aweme_list))return false
   state.received=true
   for(const a of doc.aweme_list){
    if(String(a.author?.unique_id||a.author?.short_id||'')!==data.handle)return false
    const id=a.aweme_id, t=Number(a.timer?.public_time||a.create_time)
    if(!Number.isSafeInteger(t)||t<=0||typeof id!=='string'||!/^\d{5,22}$/.test(id)){state.partial=true;continue}
    if(t<data.since){if(!a.is_top)old++;continue}
    const cart=a.status?.with_goods===true||a.anchor_info?.title_v1==='购物'||(!!a.product_id&&String(a.product_id)!=='0')
    if(!cart){if(a.status?.with_goods!==false)state.partial=true;continue}
    seen.set(id,{id,t,scheduled:!!a.timer?.public_time||a.status_value===140,caption:String(a.desc||'').slice(0,1200)})
   }
   if(doc.has_more===false||doc.has_more===0||old>=2)state.complete=true
   return true
}
function receiptQuota(docs,data){
 if(!Number.isSafeInteger(data.since)||!data.handle||!docs?.length)return null
 const seen=new Map(),state={complete:false,partial:false,received:false}
 for(const doc of docs)if(!readCartDocument(doc,data,seen,state))return null
 if(!state.complete||state.partial||!state.received)return null
 return {complete:true,items:[...seen.values()]}
}
