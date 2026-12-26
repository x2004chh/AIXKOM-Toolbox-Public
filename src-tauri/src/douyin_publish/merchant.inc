// Each run opens only its own product list. Never click a product action.
const task=await createTaskSpace(taskName,{profileId:profile})
const page=task.page('p1')
const identity=()=>{
 const here=location.origin==='https://fxg.jinritemai.com', body=document.body?.innerText||''
 if(here && /^\/login(\/|$)/.test(location.pathname) && (/抖店登录/.test(document.title)||document.querySelector('input[name=mobilecaptcha]')||/扫码登录|手机登录/.test(body)))return {error:'expired'}
 if(!here||location.pathname.replace(/\/$/,'')!=='/ffa/g/list')return {}
 if(/请完成安全验证|请完成下方验证|请选择要进入的店铺/.test(body))return {error:'verify'}
 const ids=new Set(), names=new Set()
 const visible=e=>e.getClientRects().length && getComputedStyle(e).visibility!=='hidden'
 const addName=s=>{if(s&&s.length<=64&&!/[\n\r]|^切换店铺$|^店铺名称$/.test(s))names.add(s)}
 for(const el of document.querySelectorAll('header,nav,[role=banner],[class*="shop" i],[class*="merchant" i],[class*="header" i],[class*="store" i],[role=menu],[role=tooltip],[class*="popover" i]')){
   if(!visible(el)||el.closest('table,[role=grid],[role=table]'))continue
   const s=(el.innerText||'').trim()
   if(s.length>1600)continue
   for(const m of s.matchAll(/(?:店铺|商家)\s*(?:ID|编号|id|Id)\s*[:：]?\s*([1-9]\d{3,19})(?!\d)/g))ids.add(m[1])
   const title=s.match(/店铺名称\s*[:：]?\s*([^\n]{1,64})/)
   if(title)addName(title[1].trim())
   if(/(?:shop|store|merchant)[-_ ]?(?:name|title)/i.test(String(el.className)))addName(s)
 }
 const labels=body.split('\n').map(x=>x.trim()).filter(Boolean)
 for(let i=0;i<labels.length;i++){
   const m=labels[i].match(/^店铺\s*(?:ID|编号)\s*[:：]?\s*(\d{4,20})?$/i)
   if(!m)continue
   const id=m[1]||labels[i+1]
   if(/^[1-9]\d{3,19}$/.test(id))ids.add(id)
   if(!names.size&&/店$|旗舰店|专卖店|专营店/.test(labels[i-1]||''))addName(labels[i-1])
 }
 return {id:ids.size===1?[...ids][0]:'',name:names.size===1?[...names][0]:''}
}
const fail=code=>{throw new Error(code)}
const readID=async()=>{
 const a=await page.evaluate(identity)
 if(a.error==='expired'){
    await new Promise(resolve=>setTimeout(resolve,1200))
    const again=await page.evaluate(identity)
    if(again.error)fail(again.error)
    return again
 }
 if(a.error)fail(a.error)
 return a
}
const pause=ms=>new Promise(resolve=>setTimeout(resolve,ms))
const hoverTarget=()=>{
       for(const s of ['[class*="headerShopName" i]','header [class*="shopName" i]','[class*="shop-name" i]','[class*="shopName" i]','[class*="storeName" i]','[class*="merchantName" i]']){
         const el=document.querySelector(s)
         if(el && el.getClientRects().length && !el.closest('table')&&document.querySelectorAll(s).length===1)return s
       }
       return ''
      }
async function identify(){
 await page.goto('https://fxg.jinritemai.com/ffa/g/list')
 let shop,hoverSelector
 for(let i=0;i<14;i++){
    shop=await readID()
    if(shop.id&&shop.name)break
    if(i===2||i===7){
      const selector=await page.evaluate(hoverTarget)
      if(selector){hoverSelector=selector;await page.snapshot();await page.hover(selector,{timeout:2000}).catch(()=>{})}
    }
    await pause(550)
 }
 if(!shop.id||!shop.name)fail('identity')
 return shop
}
async function read(expected,ids,shop){
 shop??=await identify()
 let hoverSelector
 if(expected && expected!==shop.id)fail('wrong')
 const check=async()=>{
    let cur=await readID()
    if(!cur.id && !hoverSelector)hoverSelector=await page.evaluate(hoverTarget)
    if(!cur.id && hoverSelector){
      await page.hover(hoverSelector,{timeout:2000}).catch(()=>{})
      await pause(600)
      cur=await readID()
    }
    if(!cur.id || cur.id!==shop.id)fail('wrong')
 }
 const results={shop}
 await page.snapshot()
 const wanted=new Set(ids)
 async function list(shelf){
   let total, previous=new Set(), all=new Map()
   const action=async cmd=>{
    for(let tries=0;tries<35;tries++){
     if(Date.now()-start>1100000)fail('timeout')
     const r=await page.evaluate(/*CATALOG*/, 'stock:'+shelf+':'+cmd)
     if(r?.error){await check(); fail('layout')}
     if(r&&!r.waiting)return r
     await pause(300)
    }
    await check();fail('layout')
   }
   await action('select')
   await action('reset')
   await action('query')
   await pause(800)
   let first=true
   for(let n=0;n<400;n++){
    await check()
    let lastScroll=-1, current=new Map(), snap
    await action('top')
    for(let k=0;k<500;k++){
      let stable=''
      for(let t=0;t<38;t++){
       snap=await action('sample')
       const key=JSON.stringify(snap)
       if(key===stable && !(snap.rows||[]).some(s=>previous.has(s)))break
       if(t===37)fail('partial')
       stable=key
       await pause(300)
      }
      if(snap.shelf!==shelf||!Number.isSafeInteger(snap.total)||first&&snap.prev)fail('partial')
      total??=snap.total
      if(total!==snap.total)fail('partial')
      for(const [index,text] of snap.rows.entries()){
       const id=text.match(/(?:^|\s)ID\s*[:：]\s*([1-9]\d{5,19})(?=\s|$)/)?.[1]
       const sales=snap.sales[index]??null
       const entry=shelf==='on'?{id,sales,text,codes:snap.codes[index],link:snap.links[index],image:snap.images?.[index]||''}:{id,sales}
       if(current.get(id)?.image&&!entry.image)entry.image=current.get(id).image
       if(!id || all.has(id) || current.has(id)&&JSON.stringify({...current.get(id),image:''})!==JSON.stringify({...entry,image:''}))fail('partial')
       current.set(id,entry)
      }
      if(snap.bottom)break
      if(k===499||snap.scroll<=lastScroll)fail('partial')
      lastScroll=snap.scroll
      await action('scroll')
    }
    for(const [id,item] of current)all.set(id,item)
    if(!snap.next){
      if(all.size!==total)fail('partial')
      const items=[...all.values()].filter(item=>shelf==='on'||wanted.has(item.id))
      return {complete:true,total:items.length,items}
    }
    if(!current.size||all.size>=total)fail('partial')
    previous=new Set(snap.rows)
    first=false
    await action('next')
    await pause(450)
   }
   fail('partial')
 }
 results.on=await list('on')
 for(const item of results.on.items)wanted.delete(item.id)
 if(wanted.size){
    try{results.off=await list('off')}
    catch(e){if(e.message!=='layout')throw e}
 }
 await check()
 return results
}
// Only the official store chooser can change shop context. No product actions.
async function moveTo(current,target){
 if(current.id===target.id && target.id)return current
 if(!target.name || target.name===current.name)fail('wrong')
 const sel=await page.evaluate(hoverTarget)
 if(!sel)fail('identity')
 await page.snapshot()
 await page.hover(sel,{timeout:4000})
 await page.waitForFunction(()=>document.body.innerText.includes("切换组织/店铺"),undefined,{timeout:5000})
 if((await readID()).id!==current.id)fail('wrong')
 await page.snapshot()
 await page.click('text="切换组织/店铺"')
 await page.waitForSelector('[role=dialog] [class*=roleItem]',{timeout:6000})
 await page.snapshot()
 const ok=await page.evaluate(({from,to})=>{
   if(location.origin!=='https://fxg.jinritemai.com')return false
   const cards=[...document.querySelectorAll('[role=dialog] [class*=roleItem]')].filter(e=>e.getClientRects().length && e.innerText.startsWith('抖店工作台\n'))
   const match=name=>cards.filter(e=>e.innerText.split('\n')[1]?.trim()===name)
   if(match(from).length!==1 || match(to).length!==1)return false
   const card=match(to)[0]
   card.scrollIntoView({block:'center'})
   const b=card.getBoundingClientRect()
   if(!card.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2)))return false
   card.click()
   return true
 },{from:current.name,to:target.name})
 if(!ok)fail('chooser')
 await page.waitForFunction(()=>location.pathname!=='/ffa/g/list',undefined,{timeout:12000}).catch(()=>{})
 await page.waitForFunction(name=>Array.from(document.querySelectorAll('[class*="shopName" i],[class*="shop-name" i]')).some(e=>e.getClientRects().length&&e.innerText.split('\n')[0].trim()===name),target.name,{timeout:12000}).catch(()=>{})
 const next=await identify()
 if((target.id && next.id!==target.id)||next.name!==target.name)fail('wrong')
 return next
}
const failure=e=>({error:['expired','wrong','identity','verify','layout','partial','chooser','restore','timeout'].includes(e.message)?e.message:'unavailable'})
const start=Date.now()
let loginLost=false
async function rotate(queue){
 let original=await identify()
 const io=typeof journal==='string'?await import('node:fs/promises'):null
 if(io){
    try{
      const saved=JSON.parse(await io.readFile(journal,'utf8'))
      if(!saved.id||!saved.name)fail('restore')
      original=await moveTo(original,saved)
      await io.unlink(journal)
    }catch(e){if(e.message==='expired')throw e;if(e.code!=='ENOENT')fail('restore')}
 }
 let current=original, moved=false, restored=false
 const entries=[]
 const ordered=queue.slice().sort((a,b)=>Number(b.id===original.id)-Number(a.id===original.id))
 try{
   for(const target of ordered){
     try{
       if(Date.now()-start>1100000)fail('timeout')
       if(current.id!==target.id){
         if(!moved && io)await io.writeFile(journal,JSON.stringify(original),{flag:'wx'})
         moved=true
         current=await moveTo(current,target)
       }
       let result
       try{result=await read(target.id,target.ids,current)}
       catch(e){
         if(!['layout','partial'].includes(e.message))throw e
         current=await identify()
         result=await read(target.id,target.ids,current)
       }
       entries.push({index:target.index,result})
     }catch(e){
       if(e.message==='expired')loginLost=true
       entries.push({index:target.index,result:failure(e)})
       if(['expired','verify','wrong','timeout'].includes(e.message))break
       current=await identify()
     }
   }
 }finally{
   if(moved){
     for(let k=0;k<2&&!restored;k++){
       try{
         const actual=await identify()
         const back=await moveTo(actual,original)
         restored=back.id===original.id
       }catch(e){if(e.message==='expired')loginLost=true;if(['expired','verify'].includes(e.message))break}
     }
     if(!restored)fail(loginLost?'expired':'restore')
     if(io)await io.unlink(journal)
   }
 }
 return {entries,original,restored:!moved||restored}
}
try{
 const result=typeof targets==='undefined'||!targets.length?await read(expected,ids):await rotate(targets)
 if(typeof outputPath==='string'){
   await (await import('node:fs/promises')).writeFile(outputPath,JSON.stringify(result),{flag:'wx'})
   console.log('AIX_SHOP={"saved":true}')
 }else console.log('AIX_SHOP='+JSON.stringify(result))
}
catch(e){console.log('AIX_SHOP='+JSON.stringify(failure(e)))}
