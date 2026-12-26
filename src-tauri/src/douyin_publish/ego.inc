if(!identity.ok||!data||!expected||identity.handle!==expected)reply(identity)
else {
 let existingProof=null
 const hints=['点击发布后，如作品还在上传中，请勿关闭页面，等待上传发布完成。','Hi，我是发文助手，可以帮助你在发布前，检测作品问题，提出优化建议，降低违规风险。','作品未见异常']
 let ready=!!data.resume
 let stage='打开上传入口'
 let deadline=Date.now()+95000
 const mark=async(n,seconds)=>{
  if(Date.now()>deadline)throw Error('操作已超时')
  deadline=Date.now()+seconds*1000
  if(typeof stepFile!=='undefined')await (await import('node:fs/promises')).writeFile(stepFile,String(n))
 }
 try{
  const allowed=()=>page.evaluate(()=>location.origin==='https://creator.douyin.com'&&location.pathname.startsWith('/creator-micro/content/')&&!/扫码登录|安全验证|验证码登录/.test(document.body.innerText))
  const checkWorks=async()=>{
   const works=await task.newPage()
   try{
    await works.goto('https://creator.douyin.com/creator-micro/content/manage')
    await works.waitForFunction(()=>[...document.querySelectorAll('article[class*="creator-work-card-"]')].some(e=>/\d{4}年\d{1,2}月\d{1,2}日/.test(e.innerText))||/暂无作品|还没有作品/.test(document.body.innerText),undefined,{timeout:15000})
    return await works.evaluate(({title,tags,time})=>{
     if(location.origin!=='https://creator.douyin.com'||location.pathname!=='/creator-micro/content/manage')return 'unknown'
     const norm=s=>s.replace(/[\s\u200b\ufeff]/g,'')
     const slot=norm(time.replace('-','年').replace('-','月').replace('T','日'))
     const cards=[...document.querySelectorAll('article[class*="creator-work-card-"]')].filter(e=>e.getClientRects().length).map(e=>norm(e.innerText))
     if(/安全验证|验证码登录|扫码登录/.test(document.body.innerText))return 'unknown'
     if(!cards.length&&/暂无作品|还没有作品/.test(document.body.innerText))return 'clear'
     if(!cards.length||!cards.some(t=>/\d{4}年\d{1,2}月\d{1,2}日/.test(t)))return 'unknown'
     const related=cards.filter(t=>t.includes(slot)||t.includes(norm(title)))
     if(!related.length)return 'clear'
     return related.length===1&&related[0].includes('定时发布')&&related[0].includes(slot)&&related[0].includes(norm(title+tags))?'scheduled':'conflict'
    },{title:data.title,tags:data.tags,time:data.time})
   }finally{await works.close()}
  }
  {
   await mark(1,90)
  stage='未能排除重复提交，请核对作品管理'
   const existing=await checkWorks()
   if(existing==='scheduled'){
    ready=false
    stage='作品管理已有相同的定时作品，请核对结果'
    existingProof=await findReceipt(task,data,2)
    throw Error()
   }
   if(existing==='conflict'){ready=false;stage='作品管理中有同标题或同时间作品，请先核对';throw Error()}
   if(existing!=='clear')throw Error()
  }
  await mark(2,385)
  if(!data.resume){
  await page.goto('https://creator.douyin.com/creator-micro/content/upload')
  if(!await allowed())throw Error()
  const selector='input[type=file][accept*="video"]'
  await page.waitForSelector(selector,{state:'attached',timeout:15000})
  await page.snapshot()
  if(!await page.evaluate(s=>document.querySelectorAll(s).length===1,selector))throw Error()
  stage='视频上传'
  // The creator page includes a persistent tooltip even after upload.
  // Strip only exact informational lines, never a status or warning.
  await page.setInputFiles(selector,[data.path])
  }else{
   stage='原草稿已变更或登录失效'
   await page.snapshot()
   if(!await allowed())throw Error()
  }
  stage='等待视频上传完成'
  // The title form is also mounted while bytes are still being transferred.
  // Require the actual player for this work and the final, editable form.
  const uploaded=({ignore,len})=>{
   const lines=document.body.innerText.split('\n').map(t=>t.trim()).filter(t=>!ignore.includes(t))
   const videos=[...document.querySelectorAll('video')].filter(e=>e.getClientRects().length)
   return location.pathname==='/creator-micro/content/post/video'&&
    videos.length===1&&len>0&&Math.abs(videos[0].duration-len)<=1.01&&
    lines.some(t=>t.includes('定时发布'))&&lines.includes('重新上传')&&
    document.querySelector('input[placeholder*="作品标题"]:not([disabled]):not([readonly])')&&
    document.querySelector('[contenteditable=true]')&&
    !lines.some(t=>/上传中|处理中|正在上传|正在处理|上传失败|取消上传|上传过程中|已上传[：:]|剩余时间[：:]/.test(t))
  }
  if(!data.resume||data.early){
   await page.waitForFunction(uploaded,{ignore:hints,len:data.len},{timeout:data.resume?20000:360000})
   if(!await allowed())throw Error()
   ready=!!data.cover
  }
  // Slate renders an empty paragraph with a zero-width space.
  const inspect=({title,edit})=>{
   const clean=s=>s.replace(/[\u200b\ufeff]/g,'').trim().replace(/\s+/g,' ')
   const visible=e=>e.getClientRects().length&&getComputedStyle(e).visibility!=='hidden'
   const titles=[...document.querySelectorAll(title)].filter(visible)
   const inputs=[...document.querySelectorAll(edit)].filter(visible)
   if(titles.length!==1||inputs.length!==1||titles[0].disabled||titles[0].readOnly)return null
   const body=inputs[0]
   const root=body.closest('.editor-kit-root-container')
   if(root?!root.contains(titles[0]):!body.hasAttribute('data-placeholder'))return null
   const topics=[...body.querySelectorAll('[data-mention="#"]')].map(e=>clean(e.innerText))
   return {title:clean(titles[0].value),tags:clean(body.innerText),topics,rich:!!body.querySelector('img,video,[contenteditable=false]')}
  }
  const fields={title:'input[placeholder*="作品标题"]',edit:'.editor-kit-root-container [contenteditable=true][data-slate-editor=true],[contenteditable=true][data-placeholder*="作品简介"]'}
  const read=()=>page.evaluate(inspect,fields)
  const clean=s=>s.replace(/[\u200b\ufeff]/g,'').trim().replace(/\s+/g,' ')
  const title=clean(data.title),tags=clean(data.tags)
  const topics=tags.split(' ')
  const sameTags=s=>s.replace(/\s*#/g,'#')===tags.replace(/\s*#/g,'#')
  const confirmed=(result,count)=>!!result&&result.title===title&&
   result.topics.length===count&&result.topics.every((word,i)=>word===topics[i])&&
   result.tags.replace(/\s*#/g,'#')===topics.slice(0,count).join('')
  const copyMatches=async()=>confirmed(await read(),topics.length)
  if(data.resume&&!data.early){
   stage='原草稿标题或已选话题不匹配'
   if(!data.cover||!await copyMatches())throw Error()
  }
  await mark(3,150)
  stage='识别作品标题和简介'
  await page.snapshot()
  await page.waitForFunction(inspect,fields,{timeout:12000})
  const start=await read()
  if(!start||!title||!tags||Array.from(title).length>30)throw Error()
  stage='请检查话题格式和数量'
  if(topics.length>5||new Set(topics).size!==topics.length||
     topics.some(t=>!/^#[^#＃\s"\u0000-\u001f]+$/u.test(t)))throw Error()
  stage='已有其他标题或简介，保留原内容'
  if(start.title&&start.title!==title||!sameTags(start.tags)&&(start.tags||start.rich))throw Error()
  stage='填写作品标题'
  if(!start.title)await page.fill(fields.title,title)
  await page.waitForFunction(({selector,title})=>{
   const a=[...document.querySelectorAll(selector)].filter(e=>e.getClientRects().length)
   return a.length===1&&a[0].value.trim().replace(/\s+/g,' ')===title
  },{selector:fields.title,title},{timeout:4000})
  const filled=await read()
  if(!filled||filled.title!==title)throw Error()
  if(!filled.tags&&!filled.rich){
   ready=false
   stage='定位话题输入框'
   const slate='.editor-kit-root-container [contenteditable=true][data-slate-editor=true]'
   await page.click(await page.evaluate(s=>document.querySelectorAll(s).length===1,slate)?slate:'[contenteditable=true][data-placeholder*="作品简介"]')
   const candidate=name=>{
    const items=[...document.querySelectorAll('span[class*="tag-hash-view-name-"]')]
    return items.filter(n=>n.getClientRects().length&&n.innerText.trim()===name&&
     n.previousElementSibling?.innerText.trim()==='#').length===1
   }
   for(const [i,topic] of topics.entries()){
    stage='第'+(i+1)+'个话题输入位置异常'
    if(!confirmed(await read(),i)||!await page.evaluate(s=>document.activeElement?.matches(s)&&
       getSelection()?.isCollapsed&&document.activeElement.contains(getSelection().focusNode),fields.edit))throw Error()
    // Selecting a suggestion adds a separator and returns the caret to the editor.
    await page.keyboard.insertText(topic)
    const name=topic.slice(1)
    stage='未找到唯一同名话题 '+topic
    await page.waitForFunction(candidate,name,{timeout:8000})
    await page.snapshot()
    if(!await page.evaluate(candidate,name))throw Error()
    await page.click('xpath=//span[contains(@class,"tag-hash-view-name-") and normalize-space(.)="'+name+'"]')
    stage='未确认话题 '+topic
    await page.waitForFunction(({edit,count})=>{
     const e=document.querySelector(edit)
     return e?.querySelectorAll('[data-mention="#"]').length===count&&document.activeElement===e
    },{edit:fields.edit,count:i+1},{timeout:4000})
    if(!confirmed(await read(),i+1))throw Error()
   }
  }
  stage='核对作品标题与话题'
  if(!await copyMatches()){
   const seen=await read()
   stage=!seen?'无法定位作品描述框':seen.title!==title?'作品标题与计划不一致':
    sameTags(seen.tags)?'已选话题 '+seen.topics.length+'/'+topics.length+'，请在候选中选择同名话题':'话题与计划不一致，请核对简介'
   throw Error()
  }
  const exact=async label=>{
   await page.snapshot()
   const ok=await page.evaluate(t=>Array.from(document.querySelectorAll('button,label,span,div,a')).filter(e=>e.getClientRects().length&&e.innerText.trim()===t&&!Array.from(e.children).some(c=>c.innerText?.trim()===t)).length===1,label)
   if(!ok)throw Error()
   await page.click('text="'+label+'"')
  }
  // The cart summary omits the ID. Require the exact ID in the input,
  // the catalog title in the dialog, and one matching saved card.
  await mark(4,150)
  const cartCard=d=>{
   const clean=s=>s.replace(/\s+/g,' ').trim()
   const cards=[...document.querySelectorAll('[class*="cart-general-"]')].filter(x=>x.getClientRects().length)
   const counts=document.body.innerText.match(/已添加商品\s*[（(]\s*\d+\s*[）)]/g)||[]
   if(!d)return !counts.length&&!cards.length
   if(counts.length!==1||!/[（(]\s*1\s*[）)]/.test(counts[0])||cards.length!==1)return false
   const lines=cards[0].innerText.split('\n').map(clean)
   return lines.includes(clean(d.name))&&lines.some(t=>/^短标题\s*[:：]/.test(t)&&t.replace(/^短标题\s*[:：]\s*/,'')===clean(d.cart))
  }
  let linkedByUrl=false
  const original=data.product
  const alternatives=[...(data.alternatives||[])]
  const cartInfo={name:data.productName,cart:data.cart}
  const advance=async()=>{
   stage='同店同货号没有其他可挂链接，请核对商品'
   const next=alternatives.shift()
   if(!next||!/^\d{8,24}$/.test(next.product)||!next.productName||!data.cart)throw Error()
   stage='换链接前核对账号页面和空购物车'
   if(Date.now()>deadline-15000||!await allowed()||!await page.evaluate(cartCard,null))throw Error()
   data.product=next.product
   data.productName=cartInfo.name=next.productName
   data.url=next.url
  }
  if(data.skipOriginal)await advance()
  // Restrict fallback to an explicit listing rejection during this attempt.
  // Timeouts, account limits, an existing card and uncertain states never qualify.
  const response=({short,id,reset})=>{
   const visible=s=>[...document.querySelectorAll(s)].filter(e=>e.getClientRects().length)
   if(/账号异常|验证身份|人机验证|安全验证|登录失效|验证码登录|达到上限|次数已用完|暂无权限|账号权限/.test(document.body.innerText))return 'blocked'
   const notices=visible('.semi-toast-content,[class*="toast-content"],.semi-form-field-error-message-text,.semi-notification-notice-content,[role="alert"],.semi-form-field-error-message,[class*="link-error"],[class*="error-message"]')
   const rejected=s=>/(?:该|此|当前)?商品(?:链接)?(?:已被|已经|已|暂时)?(?:下架|售罄|无库存|库存不足|不存在|失效|无效|不可推广|不支持推广|不支持挂载|不支持添加|不在售|无法推广|禁止推广|不可挂载|无法挂载|不可添加|不能添加|无法添加)|(?:商品链接|商品ID)(?:有误|错误)|未找到该商品/.test(s.replace(/\s/g,''))
   const messages=notices.map(n=>n.innerText||'')
   if(messages.some(t=>/权限|限额|账号|风控|上限|验证|频繁|网络|稍后重试/.test(t)))return 'blocked'
   const error=messages.some(rejected)
   if(short){
    if(visible(short).length)return error||reset?'blocked':'ok'
    return reset?(error?'':'clear'):error?'reject':''
   }
   const rows=visible('tr,[role=row]').filter(r=>r.innerText.split(/\D+/).includes(id))
   if(rows.length>1)return 'blocked'
   if(rows.length===1){
    const controls=rows[0].querySelectorAll('input[type=radio],input[type=checkbox]')
    if(controls.length===1&&!controls[0].checked&&controls[0].disabled&&/已下架|不可推广|已售罄|不支持挂载/.test(rows[0].innerText))return 'reject'
    return 'ok'
   }
   return ''
  }
  const checkCart=()=>page.evaluate(cartCard,data.product?cartInfo:null)
  if(data.resume&&!data.early){
   stage='原草稿的商品卡或短标题不匹配'
   if(!await checkCart())throw Error()
   linkedByUrl=!!data.product
  }else if(data.product){
   stage='打开商品入口'
   if(!await page.evaluate(cartCard,null))throw Error()
   const option='[role=option],.semi-select-option'
   const visibleLabel=t=>page.evaluate(t=>[...document.querySelectorAll('button,label,span,div,a')].some(e=>e.getClientRects().length&&e.innerText.trim()===t),t)
   if(!await visibleLabel('商品')&&!await visibleLabel('购物车')){
    const menu='xpath=//*[contains(concat(" ",normalize-space(@class)," ")," semi-select ")][.//*[@data-code="-11" and normalize-space(.)="位置"]]'
    await page.snapshot()
    if(!await page.evaluate(()=>{const a=document.querySelectorAll('.semi-select [data-code="-11"]');return a.length===1&&a[0].innerText.trim()==='位置'}))throw Error()
    await page.click(menu)
    await page.waitForFunction(s=>[...document.querySelectorAll(s)].some(e=>e.getClientRects().length&&['购物车','商品'].includes(e.innerText.trim())),option,{timeout:5000})
   }
   if(await visibleLabel('购物车')){
    stage='打开购物车'
    await page.snapshot()
    if(!await page.evaluate(()=>document.querySelectorAll('input[placeholder="粘贴商品链接"]').length===1))await page.click('text="购物车"')
    const link='input[placeholder="粘贴商品链接"]'
    await page.waitForSelector(link,{timeout:8000})
    await page.snapshot()
    stage='核对商品链接与货号'
    if(!/^\d{8,24}$/.test(data.product)||!data.productName||!data.cart)throw Error()
    let url=''
    const short='.semi-modal-body input[placeholder="请输入商品短标题"]'
    const linkIs=value=>page.evaluate(({link,value})=>{
     const a=document.querySelectorAll(link)
     return a.length===1&&a[0].value===value
    },{link,value})
    for(;;){
     if(!await linkIs(url)||!await page.evaluate(cartCard,null))throw Error()
     url='https://haohuo.jinritemai.com/ecommerce/trade/detail/index.html?id='+data.product
     await page.fill(link,url)
     if(!await linkIs(url))throw Error()
     stage='核对商品链接输入状态'
     await page.waitForFunction(response,{short,reset:true},{timeout:5000})
     if(await page.evaluate(response,{short,reset:true})!=='clear'||!await linkIs(url)||!await allowed()||!await page.evaluate(cartCard,null))throw Error()
     stage='添加商品链接'
     await page.snapshot()
     await page.click('text="添加链接"')
     await page.waitForFunction(response,{short},{timeout:12000})
     const state=await page.evaluate(response,{short})
     if(state==='ok')break
     if(state!=='reject'||!await linkIs(url))throw Error()
     await advance()
    }
    await page.snapshot()
    stage='核对商品原标题'
    const matches=value=>page.evaluate(({short,name,value})=>{
     const fields=document.querySelectorAll(short)
     if(fields.length!==1||fields[0].value!==value)return false
     const lines=fields[0].closest('.semi-modal-body').innerText.split('\n').map(t=>t.trim()).filter(Boolean)
     const i=lines.indexOf('商品原标题')
     return i>=0&&lines[i+1]===name.trim()
    },{short,name:data.productName,value})
    if(!await linkIs(url)||!await matches(''))throw Error()
    stage='填写小黄车商品短标题'
    await page.fill(short,data.cart)
    await page.snapshot()
    if(!await matches(data.cart)||!await linkIs(url))throw Error()
    await page.click('loc=role:button[name="完成编辑"]')
    stage='核对已添加商品与短标题'
    await page.waitForSelector(short,{state:'hidden',timeout:8000})
    await page.waitForFunction(cartCard,cartInfo,{timeout:8000})
    linkedByUrl=true
   }else{
    await exact('商品')
    stage='查找商品 ID 或链接'
    await page.waitForFunction(()=>Array.from(document.querySelectorAll('input')).some(e=>e.getClientRects().length&&/商品ID|商品链接/i.test(e.placeholder))||[...document.querySelectorAll('button,span,div,a')].some(e=>e.getClientRects().length&&e.innerText.trim()==='添加商品'),undefined,{timeout:5000})
    if(!await page.evaluate(()=>[...document.querySelectorAll('input')].some(e=>e.getClientRects().length&&/商品ID|商品链接/i.test(e.placeholder))))await exact('添加商品')
    await page.waitForFunction(()=>Array.from(document.querySelectorAll('input')).some(e=>e.getClientRects().length&&/商品ID|商品链接/i.test(e.placeholder)),undefined,{timeout:5000})
    await page.snapshot()
    const product='input[placeholder*="商品ID" i],input[placeholder*="商品链接"]'
    const type=await page.evaluate(s=>{const a=document.querySelectorAll(s);return a.length===1?a[0].placeholder:''},product)
    if(!type)throw Error()
    for(;;){
     await page.fill(product,/商品ID/i.test(type)?data.product:data.product===original?data.url:'https://haohuo.jinritemai.com/ecommerce/trade/detail/index.html?id='+data.product)
     await page.keyboard.press('Enter')
     await page.waitForFunction(response,{id:data.product},{timeout:9000})
     const state=await page.evaluate(response,{id:data.product})
     if(state==='ok')break
     if(state!=='reject')throw Error()
     await advance()
    }
    const hit=await page.evaluate(id=>{const rs=Array.from(document.querySelectorAll('tr,[role=row]')).filter(r=>r.getClientRects().length&&r.innerText.split(/\D+/).includes(id));if(rs.length!==1)return false;const controls=rs[0].querySelectorAll('input[type=radio],input[type=checkbox]');return controls.length===1&&!controls[0].checked&&!controls[0].disabled},data.product)
    stage='核对商品和小黄车标题'
    if(!hit)throw Error()
    await page.snapshot()
    await page.click('xpath=//*[self::tr or @role="row"][contains(.,"'+data.product+'")]//input[@type="radio" or @type="checkbox"]')
    await exact('下一步')
    const short='input[placeholder*="商品标题"],input[placeholder*="短标题"]'
    await page.waitForSelector(short,{timeout:5000});await page.snapshot()
    await page.fill(short,data.cart)
    await exact('确定')
   }
  }
  if(original!==data.product){
   if(!linkedByUrl){
    stage='核对顺延后的商品和短标题'
    await page.waitForFunction(d=>document.body.innerText.split(/\D+/).includes(d.product)&&document.body.innerText.includes(d.cart),{product:data.product,cart:data.cart},{timeout:6000})
   }
   stage='保存顺延后的商品链接'
   const persist=async id=>{
    const fs=await import('node:fs/promises')
    const tmp=new URL('choice.tmp',stepFile)
    await fs.writeFile(tmp,id,{flag:'wx'})
    await fs.rename(tmp,new URL('product-choice',stepFile))
    for(let i=0;i<80;i++){
     await new Promise(r=>setTimeout(r,100))
     if(await fs.readFile(new URL('product-ack',stepFile),'utf8').catch(()=>null)===id)return true
    }
    return false
   }
   if(!await persist(data.product))throw Error()
  }
  // The editor exposes separate AI reference uploads and horizontal/vertical controls.
  // Verify the rendered preview and the saved card against the local JPEG.
  await mark(5,150)
  const coverMatches=({rgb,preview})=>{
   const visible=e=>e.getClientRects().length&&e.getBoundingClientRect().width>0
   if(!Array.isArray(rgb)||rgb.length!==18*24*3)return false
   let source
   if(preview){
    const canvases=[...document.querySelectorAll('.dy-creator-content-modal-content canvas.lower-canvas')]
     .filter(c=>visible(c)&&c.width>0&&Math.abs(c.width/c.height-.75)<.05)
    if(canvases.length!==1)return false
    source=canvases[0]
   }else{
    if(document.body.innerText.includes('竖封面预览（3:4）'))return false
    const cards=[...document.querySelectorAll('[class*="coverControl-"]')].filter(e=>visible(e)&&e.innerText.includes('竖封面3:4'))
    if(cards.length!==1||cards[0].innerText.includes('选择封面'))return false
    source=cards[0].querySelector('img')
    if(!source?.complete||!source.naturalHeight||Math.abs(source.naturalWidth/source.naturalHeight-.75)>.02)return false
   }
   try{
    const canvas=document.createElement('canvas')
    canvas.width=18;canvas.height=24
    const ctx=canvas.getContext('2d')
    ctx.imageSmoothingQuality='high'
    ctx.drawImage(source,0,0,18,24)
    const pixels=ctx.getImageData(0,0,18,24).data
    let diff=0,opacity=0
    for(let i=0,j=0;i<pixels.length;i++){
     if(i%4===3)opacity+=pixels[i]
     else diff+=Math.abs(pixels[i]-rgb[j++])
    }
    return opacity/(18*24)>220&&diff/rgb.length<(preview?23:15)
   }catch{return false}
  }
  if(data.resume&&!data.early){
   stage='原草稿封面与本地不一致'
   if(!await page.evaluate(coverMatches,{rgb:data.coverRgb,preview:false}))throw Error()
  }else if(data.cover){
   stage='定位竖封面 3:4'
   await page.snapshot({scope:'full_page'})
   const vertical='xpath=//div[contains(@class,"coverControl-")][.//*[contains(@class,"cover-tip-") and normalize-space(.)="竖封面3:4"]]//div[normalize-space(text())="选择封面"]'
   if(!await page.evaluate(s=>document.evaluate(s.slice(6),document,null,XPathResult.ORDERED_NODE_SNAPSHOT_TYPE,null).snapshotLength===1,vertical))throw Error()
   await page.click(vertical)
   stage='识别竖封面上传框'
   const uploader='[class*="modal-content"] [class*="selectArea-"] .semi-upload > input.semi-upload-hidden-input[type=file][accept*="image"]'
   await page.waitForSelector(uploader,{state:'attached',timeout:12000})
   await page.snapshot({scope:'full_page'})
   if(!await page.evaluate(s=>{
    const a=document.querySelectorAll(s)
    return a.length===1&&a[0].parentElement.parentElement.innerText.includes('上传封面')&&
     a[0].closest('.dy-creator-content-modal-content')?.innerText.includes('竖封面预览（3:4）')
   },uploader))throw Error()
   stage='上传已保存的竖封面'
   await page.setInputFiles(uploader,[data.cover])
   stage='等待竖封面预览与本地图片一致'
   await page.waitForFunction(coverMatches,{rgb:data.coverRgb,preview:true},{timeout:25000})
   await page.snapshot({scope:'full_page'})
   stage='完成竖封面编辑'
   await page.click('xpath=//div[contains(@class,"dy-creator-content-modal-content")]//button[normalize-space(.)="完成"]')
   const nextCoverStep=()=>{
    if([...document.querySelectorAll('button')].some(e=>e.getClientRects().length&&e.innerText.trim()==='暂不设置')&&
       document.body.innerText.includes('设置横封面获更多流量'))return 'optional'
    return document.body.innerText.includes('竖封面预览（3:4）')?'':'saved'
   }
   await page.waitForFunction(nextCoverStep,undefined,{timeout:18000})
   if(await page.evaluate(nextCoverStep)==='optional'){
    stage='保留竖封面并跳过可选横封面'
    await page.snapshot({scope:'full_page'})
    await page.click('loc=role:button[name="暂不设置"]')
   }
   stage='核对抖音已保存的竖封面'
   await page.waitForFunction(coverMatches,{rgb:data.coverRgb,preview:false},{timeout:30000})
  }
  // A single account can be rendered in several cover and video previews.
  // This supplements the mandatory creator-home handle check before submission.
  const previewAuthor=({nickname,wait})=>{
   const clean=s=>(s||'').replace(/[\u200b\ufeff]/g,'').trim().replace(/\s+/g,' ')
   const names=new Set()
   const collect=(selector,video)=>{
    for(const e of document.querySelectorAll(selector)){
     if(!e.getClientRects().length||getComputedStyle(e).visibility!=='visible'||e.closest?.('[hidden],[aria-hidden="true"],[inert]'))continue
     if(e.checkVisibility&&!e.checkVisibility({opacityProperty:true,visibilityProperty:true}))continue
     const label=clean(e.innerText)
     if(!label)continue
     // Cover layout contains a grid of dummy cards. Ignore only a masked
     // nickname *and* masked title in an explicitly marked placeholder card.
     if(!video && /^\*+$/.test(label)){
      const tile=e.closest?.('[class*="cover-info-"][class*="occupy-position-"]')
      const title=tile?.querySelector('[class*="describe-"]')
      if(title && /^\*+$/.test(clean(title.innerText)))continue
     }
     // Only the video layout adds a literal @ before the nickname.
     names.add(video&&label.startsWith('@')?clean(label.slice(1)):label)
    }
   }
   collect('[class*="user-name-"]',true)
   collect('[class*="avatar-box-"] [class*="nickname-"]',false)
   const match=names.size===1&&!!clean(nickname)&&names.has(clean(nickname))
   if(wait)return match
   if(!names.size)return '未读取到发布预览昵称'
   if(names.size>1)return '预览昵称不一致，请检查发布账号'
   return match?'一致':'预览昵称与登录账号不符'
  }
  ready=!!data.cover&&(!data.product||linkedByUrl)
  await mark(6,90)
  const immediate=data.localDue===true
  if(immediate){
   stage='核对本机到点发布模式'
   await page.snapshot({scope:'full_page'})
   const selected=await page.evaluate(()=>[...document.querySelectorAll('[role=radio][aria-checked=true],input[type=radio]:checked')].map(e=>e.closest('label')?.innerText.trim()))
   if(!selected.includes('立即发布')&&selected.includes('定时发布'))await exact('立即发布')
  }else{
  stage='核对定时'

  await page.snapshot({scope:'full_page'})
  if(!await page.evaluate(()=>Array.from(document.querySelectorAll('[role=radio][aria-checked=true],input[type=radio]:checked,input[type=checkbox]:checked')).some(x=>x.closest('label')?.innerText.trim()==='定时发布')))await exact('定时发布')
  await page.waitForFunction(()=>Array.from(document.querySelectorAll('input')).some(el=>el.getClientRects().length&&(el.type==='datetime-local'||/^\d{4}[-/]\d\d[-/]\d\d \d\d:\d\d/.test(el.value))),undefined,{timeout:5000})
  await page.snapshot()
  const dt=await page.evaluate(()=>{const a=Array.from(document.querySelectorAll('input')).filter(el=>el.getClientRects().length&&(el.type==='datetime-local'||/^\d{4}[-/]\d\d[-/]\d\d \d\d:\d\d/.test(el.value)));return a.length===1?[a[0].type,a[0].value,a[0].readOnly||a[0].disabled]:null})
  if(!dt)throw Error()
  const byPlaceholder=dt[0]!=='datetime-local'&&await page.evaluate(()=>document.querySelectorAll('input[placeholder="日期和时间"]').length===1)
  const dtSel=byPlaceholder?'input[placeholder="日期和时间"]':dt[0]==='datetime-local'?'input[type=datetime-local]':'input[value="'+dt[1]+'"]'
  if(dt[1].replace(' ','T')!==data.time){
   if(dt[2]){stage='平台定时时间已锁定且与计划不符';throw Error()}
   await page.fill(dtSel,dt[0]==='datetime-local'?data.time:data.time.replace('T',' '))
   await page.keyboard.press('Tab')
  }
  }
  await mark(7,90)
  stage='核对发布账号的抖音号'
  // The preview is a UI hint, not the account key. Confirm the same
  // unique creator handle twice in this task space, including on resume.
  const account=await task.newPage()
  let verified
  try{
   await account.goto('https://creator.douyin.com/creator-micro/home')
   await account.waitForFunction(()=>/抖音号[：:]|扫码登录|验证码登录/.test(document.body.innerText),undefined,{timeout:15000})
   verified=await account.evaluate(()=>{
    const text=document.body.innerText
    if(location.origin!=='https://creator.douyin.com'||/扫码登录|安全验证|验证码登录/.test(text))return null
    const a=text.split('\n').map(t=>t.trim()).filter(Boolean)
    const indices=a.flatMap((t,i)=>/^抖音号[：:]/.test(t)?[i]:[])
    if(indices.length!==1||!indices[0])return null
    const i=indices[0]
    return {handle:a[i].slice(4).trim()||a[i+1]||'',nickname:a[i-1].slice(0,50)}
   })
   if(!verified||verified.handle!==expected||verified.handle!==data.handle||verified.handle!==identity.handle){
    stage='当前抖音号不唯一、与绑定账号不符或登录已失效'
    throw Error()
   }
   if(!clean(identity.nickname)||clean(verified.nickname)!==clean(identity.nickname)){
    stage='两次读取的创作者昵称不一致，请核对登录账号'
    throw Error()
   }
  }finally{await account.close()}
  stage='核对当前预览中的发布账号'
  const previewCheck=()=>page.evaluate(previewAuthor,{nickname:verified.nickname,wait:false})
  const absent='未读取到发布预览昵称'
  const firstAuthor=await previewCheck()
  if(firstAuthor!==absent&&firstAuthor!=='一致'){stage=firstAuthor||stage;throw Error()}
  if(firstAuthor===absent)await page.waitForFunction(previewAuthor,{nickname:verified.nickname,wait:true},{timeout:2500}).catch(()=>{})
  stage='发布前检查登录状态'
  await page.snapshot({scope:'full_page'})
  if(!await allowed())throw Error()
  stage='发布前复核作品标题与已选话题'
  if(!await copyMatches())throw Error()
  stage='发布前复核竖封面'
  if(data.cover&&!await page.evaluate(coverMatches,{rgb:data.coverRgb,preview:false}))throw Error()
  stage='发布前复核商品卡和短标题'
  if((linkedByUrl||!data.product)&&!await checkCart())throw Error()
  stage='核对当前预览中的发布账号'
  // Re-read after transitions and after all other editor checks.
  const author=await previewCheck()
  // Only an absent label may use the two verified home reads. Never ignore
  // conflicting labels, a failed evaluation or a changed editor.
  if(author!=='一致'&&author!==absent){stage=author||'未读取到预览账号';throw Error()}
  stage='平台最终核对'
  const problem=await page.evaluate(d=>{
   const txt=document.body.innerText
   const matches=Array.from(document.querySelectorAll('input')).filter(x=>x.getClientRects().length&&x.value.replace(' ','T')===d.time)
   const buttons=Array.from(document.querySelectorAll('button')).filter(el=>el.getClientRects().length&&el.innerText.trim()==='发布'&&!el.disabled)
   const checked=Array.from(document.querySelectorAll('[role=radio][aria-checked=true],input[type=radio]:checked,input[type=checkbox]:checked')).map(x=>x.closest('label')?.innerText.trim())
   const warnings=txt.split('\n').filter(t=>!d.hints.includes(t.trim())&&!/^支持2小时后及14天内的定时发布。发布后如需修改时间，可前往作品管理修改[。.]?$/.test(t.trim())).join('\n')
   if(location.origin!=='https://creator.douyin.com'||location.pathname!=='/creator-micro/content/post/video')return '发布页面已变化'
   if(d.immediate?(!checked.includes('立即发布')||checked.includes('定时发布')):(matches.length!==1||!checked.includes('定时发布')||checked.includes('立即发布')))return '定时模式或时间与计划不符'
   if(/上传中|处理中|正在上传|正在处理|取消上传|上传过程中|已上传[：:]|剩余时间[：:]|失败|违规|需修改|安全验证|审核中|异常|无法发布/.test(warnings))return '发布页仍有待处理提示'
   if(d.product&&!d.verifiedCard&&(!txt.split(/\D+/).includes(d.product)||!txt.includes(d.cart)))return '商品与计划不符'
   if(buttons.length!==1||buttons[0].getAttribute?.('aria-disabled')==='true')return '发布按钮不可用或不唯一'
   if([...document.querySelectorAll('[role=dialog],.semi-modal-content')].some(el=>el.getClientRects().length&&getComputedStyle(el).visibility==='visible'))return '发布前仍有弹窗，请先核对提示'
   return '通过'
  },{hints,time:data.time,immediate,verifiedCard:linkedByUrl,product:data.product,cart:data.cart})
  if(problem!=='通过'){stage=problem||stage;throw Error()}
  const delta=Date.parse(data.time)-Date.now()
  stage=immediate?'本机发布已超时或尚未到点':'已不足平台定时所需的两小时，请重新安排'
  if(!data.submit||!Number.isFinite(delta)||(immediate?(delta>0||delta < -300000):delta<7200000))throw Error()
  stage='发布前页面已有成功提示，请核对作品管理'
  if(await page.evaluate(()=>document.body.innerText.split('\n').some(t=>/^(定时发布成功|已设置定时发布|(?:作品)?发布成功)[！!。]?$/.test(t.trim()))))throw Error()
  await mark(8,90)
  stage='等待平台回执'
  // This is the only click. Navigation can destroy the click context
  // even when the platform has already accepted the video.
  try{
   await page.click('loc=role:button[name="发布"]')
   await page.waitForFunction(d=>document.body.innerText.split('\n').some(line=>
    (d?/^(作品)?发布成功[！!。]?$/:/^(定时发布成功|已设置定时发布)[！!。]?$/).test(line.trim())),immediate,{timeout:5500})
   reply({ok:true,submittedHere:true,status:immediate?'平台提示发布成功':'平台提示定时成功'})
  }catch(err){
   if(/user_control|delegated|lost control/i.test(String(err)))throw err
   const proof=await findReceipt(task,data,3)
   if(!proof)throw Error()
   reply({ok:true,submittedHere:true,status:'作品管理已确认',...proof})
  }
 }catch(error){
  if(/permission prompt for location access/i.test(String(error))&&stage!=='等待平台回执'){
   stage='Ego Lite 等待处理定位权限，请打开标黄任务'
  }
  if(existingProof){
   reply({ok:true,status:'作品管理已确认',...existingProof})
  }else{
  const status=stage==='等待平台回执'?'发布结果待核对，请勿重复提交':'停在「'+stage+'」，工具箱未点击发布，请核对窗口'
  // A redirect to the work list is safe to release, never proof of success.
  // A draft, verification prompt or lost ownership requires a human.
  if(stage==='等待平台回执'&&!/user_control|delegated|lost control/i.test(String(error))&&
    await page.evaluate(()=>location.origin==='https://creator.douyin.com'&&
     location.pathname==='/creator-micro/content/manage'&&
     !!document.querySelector('article[class*="creator-work-card-"]')&&
     ![...document.querySelectorAll('[role=dialog],.semi-modal-content')].some(e=>e.getClientRects().length&&getComputedStyle(e).visibility==='visible')&&
     !/扫码登录|验证码登录|安全验证|人机验证|验证码|发布失败/.test(document.body.innerText)).catch(()=>false)){
   reply({ok:true,status,resultPage:true})
  }else{
  const stopped={ok:true,keep:true,status,resumable:ready&&stage!=='等待平台回执'}
  if(typeof saveStop==='function')await saveStop(stopped).catch(()=>{})
  reply(stopped)
  await task.handOff()
  }
  }
 }
}
