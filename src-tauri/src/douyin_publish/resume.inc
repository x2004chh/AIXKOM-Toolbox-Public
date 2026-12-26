const reply=v=>console.log('AIX_RESULT='+JSON.stringify(v))
const entry=(await listTaskSpaces()).filter(e=>e.name===taskName)
// A kept editor belongs to the user. Only an explicit resume action may reclaim it.
const owner=entry.length===1&&entry[0].ownership
const task=owner==='agentDelegatedToUser'?await takeOverTaskSpace(taskName):
 owner==='user'?await claimTaskSpace(taskName):null
const tabs=task?(await task.tabs()).filter(t=>t.label==='p1'&&/^https:\/\/creator\.douyin\.com\/creator-micro\/content\/post\/video(?:[?#]|$)/.test(t.url)):[]
const page=tabs.length===1?task.page('p1'):null
let identity={ok:false,keep:true,status:'停在「原编辑窗口已关闭或不可用，请先核对作品管理」，工具箱未点击发布，请核对窗口'}
if(page){
 const home=await task.newPage()
 try{
  await home.goto('https://creator.douyin.com/creator-micro/home')
  await home.waitForFunction(()=>/抖音号[：:]|扫码登录|验证码登录/.test(document.body.innerText),undefined,{timeout:18000})
  const actual=await home.evaluate(()=>{
   const lines=document.body.innerText.split('\n').map(x=>x.trim()).filter(Boolean)
   const k=lines.findIndex(x=>/^抖音号[：:]/.test(x))
   if(location.origin!=='https://creator.douyin.com'||k<1)return null
   return {handle:lines[k].slice(4).trim()||lines[k+1]||'',nickname:lines[k-1].slice(0,50)}
  })
  if(actual?.handle!==expected||!actual.nickname)throw Error()
  identity={ok:true,...actual}
 }catch{identity={ok:false,keep:true,resumable:true,status:'停在「未能确认原草稿的抖音号」，工具箱未点击发布，请核对窗口'}}
 finally{await home.close()}
}
if(!identity.ok){
 if(task)await task.handOff()
 identity.ok=true
}
