// Only inspect the creator work list loaded by the signed-in page.
// No edit, upload, publish, or retry of a submit action is permitted here.
async function findReceipt(space,plan,attempts,shared=null){
 const norm=s=>String(s??'').normalize('NFC').replace(/[\s\u200b\ufeff]/g,'')
 if(!plan.handle||!plan.title||!/^\d{4}-\d\d-\d\dT\d\d:\d\d$/.test(plan.time))return null
 const target=Date.parse(plan.time+':00+08:00')/1000
 if(!Number.isFinite(target))return null
 const caption=norm(plan.title+plan.tags)
 const slot=norm(plan.time.replace('-','年').replace('-','月').replace('T','日'))
 let work
 try{
  if(!shared)work=await space.newPage()
  for(let round=0;round<attempts;round++){
   if(round)await new Promise(resolve=>setTimeout(resolve,round===1?1800:4500))
   try{
    const snapshot=shared||await receiptSnapshot(work)
    if(!snapshot)return null
    const {cards,docs}=snapshot
    const found=new Map()
    let conflict=false
    for(const doc of docs){
     for(const a of doc.aweme_list){
      const id=a.aweme_id
      const handle=String(a.author?.unique_id||a.author?.short_id||'')
      const t=Number(a.timer?.public_time||0)
      const scheduled=t===target&&a.status_value===140
      const posted=a.status_value===102&&Number(a.create_time)>=target&&Number(a.create_time)<target+360
      if(norm(a.desc)!==caption){
       if(scheduled&&handle===plan.handle)conflict=true
       continue
      }
      if(plan.localDue?!posted||t>0:!scheduled&&!(posted&&t===target))continue
      if(handle!==plan.handle||typeof id!=='string'||!/^\d{5,24}$/.test(id))return null
      const s=a.status
      if(!s||s.is_delete||s.is_prohibited||s.is_private||s.self_see||s.in_reviewing||a.risk_infos?.warn)return null
      const cart=a.anchor_info?.title_v1==='购物'?norm(a.anchor_info.name):''
      if(cart&&cart!==norm(plan.cart))return null
      if(!plan.cart&&s.with_goods)return null
      let extra=a.anchor_info?.extra
      if(typeof extra==='string'){try{extra=JSON.parse(extra)}catch{if(extra)return null}}
      const ids=[a.product_id,a.anchor_info?.product_id,extra?.product_id,
       ...(Array.isArray(a.promotions)?a.promotions.map(p=>p?.product_id):[])].filter(x=>x!=null&&x!=='')
      if(ids.some(x=>(typeof x!=='string'&&!Number.isSafeInteger(x))||!/^\d+$/.test(String(x))||String(x)!==plan.product))return null
      const prev=found.get(id)
      if(prev&&prev.scheduled!==scheduled)return null
      const evidence=cart&&s.with_goods===true&&Number(a.video?.duration)>0&&Math.abs(Number(a.video.duration)/1000-plan.len)<=1
      found.set(id,{id,scheduled,evidence:prev?.evidence||evidence,productId:ids.length?String(ids[0]):prev?.productId,cart:prev?.cart||cart})
     }
    }
    const matching=cards.filter(line=>norm(line).includes(caption))
    if(conflict||found.size>1||matching.length>1)return null
    if(found.size!==1||matching.length!==1)continue
    const item=[...found.values()][0]
    if(plan.cart&&(!plan.product||item.cart!==norm(plan.cart)))continue
    if(item.scheduled&&(!matching[0].split('\n').some(t=>t.trim()==='定时发布')||!norm(matching[0]).includes(slot)))continue
    if(plan.cart&&!item.productId){
     // Establish the work independently. Never infer a product ID from its title.
     const lines=matching[0].split('\n').map(s=>s.trim())
     const duration=lines.find(l=>/^(?:\d+:)?\d{1,2}:\d{2}$/.test(l))
     if(!item.scheduled||!item.evidence||!plan.len||!duration||!lines.some(l=>norm(l)===slot)||
        Math.abs(duration.split(':').reduce((n,c)=>60*n+Number(c),0)-plan.len)>1||
        lines.some(l=>/^(审核中|仅自己可见|已删除|私密作品)$/.test(l)))continue
     return {workId:item.id,scheduled:true,handle:plan.handle,slot:plan.time,seconds:plan.len,
       caption:norm(plan.title+plan.tags),cart:plan.cart,cartIdMissing:true}
    }
    return {workId:item.id,productId:item.productId,scheduled:item.scheduled,handle:plan.handle}
   }catch(err){
    if(/user_control|delegated|lost control/i.test(String(err)))return null
   }
  }
 }finally{if(work)await work.close().catch(()=>{})}
 return null
}

async function receiptSnapshot(work){
    await work.events()
    await work.goto('https://creator.douyin.com/creator-micro/content/manage')
    await work.waitForFunction(()=>document.querySelector('article[class*="creator-work-card-"]')!==null||/扫码登录|验证码登录|安全验证/.test(document.body.innerText),undefined,{timeout:9000})
    const cards=await work.evaluate(()=>{
     if(location.origin!=='https://creator.douyin.com'||location.pathname!=='/creator-micro/content/manage'||/扫码登录|验证码登录|安全验证/.test(document.body.innerText))return null
     return [...document.querySelectorAll('article[class*="creator-work-card-"]')].filter(e=>e.getClientRects().length).map(e=>e.innerText)
    })
    if(!cards)return null
    const origin='https://creator.douyin.com'
    const docs=[]
    for(const e of await work.events()){
     if(e.method!=='Network.responseReceived')continue
     const u=new URL(e.params.response.url)
     if(u.origin!==origin||u.pathname!=='/janus/douyin/creator/pc/work_list')continue
     const b=await work.cdp('Network.getResponseBody',{requestId:e.params.requestId}).catch(()=>null)
     if(!b)throw Error("作品列表尚未加载")
     const doc=JSON.parse(b.base64Encoded?Buffer.from(b.body,'base64').toString():b.body)
     if(doc.status_code!==0||!Array.isArray(doc.aweme_list))continue
     docs.push(doc)
    }
    return {cards,docs}
}
async function receiptBatch(work,plans,expected,shared){
 const snapshot=shared||await receiptSnapshot(work)
 if(!snapshot)return null
 const results=[]
 for(const plan of plans){
  if(plan.handle!==expected||plan.submit||plan.resume)return null
  const proof=await findReceipt(null,plan,1,snapshot)
  if(proof)results.push({key:plan.key,proof})
 }
 return results.filter(x=>results.filter(y=>y.proof.workId===x.proof.workId).length===1)
}
