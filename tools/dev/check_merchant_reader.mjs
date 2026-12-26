// No network or browser. Run from the workspace root with Node.
import {readFileSync,mkdtempSync,unlinkSync,rmdirSync} from 'node:fs'
import {join} from 'node:path'
import {tmpdir} from 'node:os'
import assert from 'node:assert/strict'
const script=readFileSync('src-tauri/src/douyin_publish/merchant.inc','utf8').replace('/*CATALOG*/',readFileSync('crates/dedicated-session/src/catalog.js','utf8'))
const run=new (Object.getPrototypeOf(async()=>{}).constructor)('createTaskSpace','taskName','profile','expected','ids','location','document','getComputedStyle','console','setTimeout','outputPath',script)
async function check(mode,outputPath) {
 let result, pageNo=0, count=0
 const el={innerText:'演示旗舰店',className:'shopName',closest:()=>null,getClientRects:()=>[1]}
 const doc={title:'抖店',body:{innerText:'演示旗舰店\n店铺ID：620001'},querySelectorAll:()=>[el]}
 const loc={origin:'https://fxg.jinritemai.com',pathname:'/ffa/g/list'}
 if(mode==='expired'){loc.pathname='/login/common';doc.title='抖店登录'}
 if(mode==='unknown')doc.body.innerText='加载中'
 const page={
  async goto(url){assert.equal(url,loc.origin+'/ffa/g/list')},
  async snapshot(){},
  async evaluate(fn,cmd){
    if(!cmd){
     if(mode==='changed' && count++)doc.body.innerText='演示旗舰店\n店铺ID：620002'
     if(mode==='unknown' && fn.toString().includes('querySelector(s)'))return ''
     return fn()
    }
    const [,shelf,op]=cmd.split(':')
    if(op==='reset')pageNo=0
    if(op==='next')pageNo++
    if(op!=='sample'){assert(['select','reset','query','next','top'].includes(op));return {ok:true}}
    const on=shelf==='on'
    const id=on?(pageNo?'1234567890123456789':'310001'):'310002'
    return {shelf,rows:['商品 ID:'+id],codes:[['001X']],links:[''],sales:[pageNo?'199':'0'],next:on&&!pageNo,prev:!!pageNo,scroll:0,bottom:true,total:on?(mode==='partial'?3:2):1}
  }
 }
 await run(async(name,opts)=>{assert.equal(opts.profileId,'Profile 8');return {page:()=>page}},'test','Profile 8',mode==='wrong'?'999999':'620001',mode==='empty'?[]:['1234567890123456789','310002'],loc,doc,()=>({visibility:'visible'}),{log:s=>result=JSON.parse(s.slice('AIX_SHOP='.length))},fn=>fn(),outputPath)
 return result
}
const data=await check('ok')
assert.equal(data.shop.name,'演示旗舰店')
assert.deepEqual(data.on.items.map(x=>x.id),['310001','1234567890123456789'])
assert.equal(data.on.items[1].sales,'199')
assert.deepEqual(data.on.items[0].codes,['001X'])
const temp=mkdtempSync(join(tmpdir(),'aixkom-商品-'))
const file=join(temp,'goods.json')
try {
 assert.deepEqual(await check('ok',file),{saved:true})
 assert.deepEqual(JSON.parse(readFileSync(file,'utf8')),data)
 assert.deepEqual(await check('ok',file),{error:'unavailable'})
} finally {
 unlinkSync(file)
 rmdirSync(temp)
}
const empty=await check('empty')
assert.deepEqual(empty.on,data.on)
assert.equal(empty.off,undefined)
assert.deepEqual(data.off.items,[{id:'310002',sales:'0'}])
for(const [key,expected] of Object.entries({expired:'expired',unknown:'identity',partial:'partial',wrong:'wrong',changed:'wrong'}))assert.equal((await check(key)).error,expected)
console.log('PASS full catalog bootstrap and temporary output, merchant identity, pagination, explicit delisting, partial, login, wrong and switched shop')

// Exercise the real switch/restore control flow without navigating an account.
const round=new (Object.getPrototypeOf(async()=>{}).constructor)('createTaskSpace','taskName','profile','targets','journal','console','setTimeout',script)
const members=['甲','乙','丙','丁'].map((name,index)=>({name,id:String(620001+index),index,ids:[]}))
async function simulate(mode){
 const temp=mkdtempSync(join(tmpdir(),'shop-round-'))
 const journal=join(temp,'restore.json')
 let shop=members[2], result
 const seen=[], moves=[]
 const page={
  async goto(url){assert.equal(url,'https://fxg.jinritemai.com/ffa/g/list')},
  async snapshot(){},async waitForSelector(){},async waitForFunction(){},async hover(){},
  async click(s){assert.equal(s,'text="切换组织/店铺"')},
  async evaluate(fn,arg){
   if(!arg)return fn.name==='identity'?{id:shop.id,name:shop.name}:'header'
   if(typeof arg==='object'){
    assert.equal(arg.from,shop.name)
    if(mode==='stuck' && arg.to==='丙')return false
    shop=members.find(x=>x.name===arg.to)
    moves.push(shop.name)
    return true
   }
   if(arg==='stock:on:select')seen.push(shop.name)
   if(arg==='stock:on:sample'){
    if(mode==='partial'&&shop.index===1)return {error:'layout'}
    return {shelf:'on',rows:[],codes:[],sales:[],links:[],next:false,prev:false,bottom:true,total:0}
   }
   return {ok:true}
  }
 }
 const go=async()=>round(async()=>({page:()=>page}),'rotation','Profile 7',members,journal,{log:s=>result=JSON.parse(s.slice('AIX_SHOP='.length))},fn=>fn())
 await go()
 if(mode==='stuck'){
   assert.equal(result.error,'restore')
   assert.equal(JSON.parse(readFileSync(journal,'utf8')).id,members[2].id)
   mode='resume'
   await go()
 }else if(mode==='partial'){
   assert.equal(result.entries.find(e=>e.index===1).result.error,'layout')
   assert.equal(result.entries.find(e=>e.index===3).result.shop.name,'丁')
 }else{
   assert.deepEqual(seen,['丙','甲','乙','丁'])
   assert.deepEqual(moves,['甲','乙','丁','丙'])
 }
 assert.equal(result.restored,true)
 assert.equal(shop,members[2])
 rmdirSync(temp)
}
for(const mode of ['ok','partial','stuck'])await simulate(mode)
console.log('PASS original shop third, partial failure, failed return, recovery on next round')
