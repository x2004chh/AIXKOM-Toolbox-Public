const task=await createTaskSpace(taskName,{profileId:'Profile '+(index+1)})
const page=task.page('p1')
const reply=v=>console.log('AIX_RESULT='+JSON.stringify(v))
await page.goto('https://creator.douyin.com/creator-micro/home')
await page.waitForFunction(()=>/抖音号\s*[：:]\s*[a-zA-Z0-9_.-]+|扫码登录|验证码登录/.test(document.body.innerText),undefined,{timeout:18000}).catch(()=>{})
const identity=await page.evaluate(handle=>{
 const lines=document.body.innerText.split('\n').map(x=>x.trim()).filter(Boolean)
 const k=lines.findIndex(x=>/^抖音号\s*[：:]/.test(x))
 if(/安全验证|请完成验证|请完成下列验证/.test(document.body.innerText))return {ok:false,status:'需要验证'}
 if(location.origin!=='https://creator.douyin.com'||k<1)return {ok:false,status:/扫码登录|验证码登录/.test(document.body.innerText)?'需要登录':'暂未识别'}
 const actual=lines[k].replace(/^抖音号\s*[：:]/,'').trim()||lines[k+1]||''
 if(!/^[a-zA-Z0-9_.-]{1,64}$/.test(actual))return {ok:false,status:"尚未识别抖音号"}
 if(handle!==null && actual!==handle)return {ok:false,status:'账号不符'}
 return {ok:true,handle:actual,nickname:lines[k-1].slice(0,50)}
},expected)
