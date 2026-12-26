
// Capture only the visible avatar in the verified creator's identity card.
if(identity.ok)try{
 const cardAvatar = handle=>{
  if(location.origin!=='https://creator.douyin.com')return null
  const img=[...document.querySelectorAll('[class*="avatar-"] img')].find(i=>
   i.complete && i.naturalWidth>=40 &&
   i.parentElement.parentElement?.innerText?.split('\n').some(s=>s.replace(/\s/g,'').replace('：',':')==='抖音号:'+handle))
  if(!img)return null
  const {x,y,width,height}=img.getBoundingClientRect()
  if(width<40||width>180||Math.abs(width-height)>2||x<0||y<0||x+width>innerWidth||y+height>innerHeight||
     document.elementFromPoint(x+width/2,y+height/2)!==img)return null
  return {x:x+scrollX,y:y+scrollY,width,height,scale:96/width}
 }
 await page.waitForFunction(cardAvatar,identity.handle,{timeout:2200}).catch(()=>{})
 const clip=await page.evaluate(cardAvatar,identity.handle)
 if(clip){
  const {data}=await page.cdp('Page.captureScreenshot',{format:'jpeg',quality:93,clip})
  if(data?.length<=49152 && JSON.stringify(clip)===JSON.stringify(await page.evaluate(cardAvatar,identity.handle)))identity.portrait=data
 }
}catch{}
if(!data?.withPortrait)reply(identity)
