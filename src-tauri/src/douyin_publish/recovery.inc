// Published works only. Never included in the upload/submit script.
async function recoverPublished(space,data){
 const norm=v=>String(v??'').normalize('NFC').replace(/[\s\u200b\ufeff]/g,'')
 const caption=p=>norm(p.title+p.tags)
 const slot=p=>norm(p.time.replace('-','年').replace('-','月').replace('T','日'))
 const target=p=>Date.parse(p.time+':00+08:00')/1000
 const sel='article[class*="creator-work-card-"]'
 const plans=data.recover
 const hits=new Map(), pending=new Set()
 const origin='https://creator.douyin.com'
 let page, cards=[]
 try{
  page=await space.newPage()
  await page.events()
  await page.goto(origin+'/creator-micro/content/manage')
  await page.waitForSelector(sel,{timeout:14000})
  for(let step=0;step<12;step++){
   const lines=await page.evaluate(sel=>{
    if(location.origin!=='https://creator.douyin.com'||location.pathname!=='/creator-micro/content/manage'||/扫码登录|验证码登录|安全验证/.test(document.body.innerText))return null
    return [...document.querySelectorAll(sel)].filter(el=>el.getClientRects().length).map(el=>el.innerText)
   },sel)
   if(!lines?.length)return []
   cards=lines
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
    if(doc.status_code!==0||!Array.isArray(doc.aweme_list))return []
    for(const a of doc.aweme_list){
     for(const p of plans){
      if(norm(a.desc)!==caption(p))continue
      const t=Number(a.timer?.public_time||0), created=Number(a.create_time), when=target(p)
      if(t!==when&&!(created>=when&&created<when+60))continue
      const s=a.status, x=a.anchor_info||{}, id=a.aweme_id
      const hit=hits.get(p.id)||{workId:id,handle:data.handle,scheduled:false,slot:p.time}
      hits.set(p.id,hit)
      if(!s||a.status_value!==102||s.is_delete||s.is_prohibited||s.is_private||s.self_see||s.in_reviewing||a.risk_infos?.warn||
         String(a.author?.unique_id||a.author?.short_id||'')!==data.handle||typeof id!=='string'||!/^\d{5,24}$/.test(id)||hit.workId!==id||
         (p.expectedWork&&id!==p.expectedWork)||(!(created>=when&&created<when+60)&&!(p.expectedWork===id&&t===when))||(t!==0&&t!==when))hit.conflict=true
      const cart=x.title_v1==='购物'?norm(x.name):''
      if(cart&&cart!==norm(p.cart)||!p.cart&&s?.with_goods)hit.conflict=true
      if(cart&&s?.with_goods===true)hit.cart=p.cart
      let extra=x.extra
      if(typeof extra==='string'&&extra){try{extra=JSON.parse(extra)}catch{hit.conflict=true}}
      for(const value of [a.product_id,x.product_id,extra?.product_id,...(Array.isArray(a.promotions)?a.promotions.map(m=>m?.product_id):[])]){
       if(value==null||value==='')continue
       if((typeof value!=='string'&&!Number.isSafeInteger(value))||!/^\d+$/.test(String(value))||String(value)!==p.product)hit.conflict=true
       else hit.productId=String(value)
      }
     }
    }
   }
   if(plans.every(p=>hits.has(p.id))||cards.length>=100)break
   const last=await page.evaluate(sel=>{
    const item=[...document.querySelectorAll(sel)].at(-1)
    if(!item)return ''
    item.scrollIntoView({block:'start'})
    return item.innerText.slice(0,80)
   },sel)
   if(!last||!await page.waitForFunction(({sel,last})=>{
    const item=[...document.querySelectorAll(sel)].at(-1)
    return !!item&&item.innerText.slice(0,80)!==last
   },{sel,last},{timeout:4000}).catch(()=>false))break
  }
  const result=[]
  for(const p of plans){
   const h=hits.get(p.id)
   if(!h||h.conflict||pending.size||!p.title||!p.tags||!p.len||(p.cart&&(!p.product||h.cart!==p.cart)))continue
   const matching=cards.filter(c=>norm(c).includes(caption(p))&&c.split('\n').some(l=>norm(l)===slot(p)))
   if(matching.length!==1)continue
   const lines=matching[0].split('\n').map(l=>l.trim())
   if(lines.some(l=>/^(定时发布|审核中|仅自己可见|已删除|私密作品)$/.test(l)))continue
   const duration=lines.find(l=>/^(?:\d+:)?\d{1,2}:\d{2}$/.test(l))
   if(!duration||Math.abs(duration.split(':').reduce((n,c)=>60*n+Number(c),0)-p.len)>1)continue
   result.push({...h,id:p.id,caption:caption(p),seconds:p.len})
  }
  return result
 }finally{if(page)await page.close().catch(()=>{})}
}
