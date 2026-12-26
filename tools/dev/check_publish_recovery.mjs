import assert from 'node:assert/strict'
import fs from 'node:fs'
import vm from 'node:vm'
const src=fs.readFileSync('src-tauri/src/douyin_publish/recovery.inc','utf8')
const run=vm.runInNewContext(src+'\nrecoverPublished',{URL,Buffer})
const target=1798074000
const plan={id:'4',title:'轻薄 羽绒服',tags:'#轻薄 #穿搭',cart:'连帽羽绒服',product:'7000000000000000005',time:'2026-12-24T09:00',len:13}
const a={aweme_id:'7000000000000000007',desc:'轻薄 羽绒服 #轻薄  #穿搭',author:{unique_id:'account1'},timer:{public_time:target},create_time:target,status_value:102,status:{with_goods:true},anchor_info:{name:plan.cart,title_v1:'购物'}}
const card='00:12\n'+a.desc+'\n编辑作品\n2026年12月24日 09:00\n播放\n69'
async function list(items,lines=[card],plans=[plan]){
 let closed=false,ready=false
 const page={
  async goto(url){assert.equal(url,'https://creator.douyin.com/creator-micro/content/manage');ready=true},
  async waitForSelector(){},
  async events(){return ready?[{method:'Network.responseReceived',params:{response:{url:'https://creator.douyin.com/janus/douyin/creator/pc/work_list'},requestId:'1'}}]:[]},
  async evaluate(fn){return String(fn).includes('scrollIntoView')?'':lines},
  async cdp(cmd){assert.equal(cmd,'Network.getResponseBody');return {body:JSON.stringify({status_code:0,aweme_list:items})}},
  async close(){closed=true}
 }
 const rows=await run({newPage:async()=>page},{handle:'account1',recover:plans})
 assert.ok(closed)
 return rows
}
const [found]=await list([{...a,anchor_info:{}},a])
assert.equal(found.workId,a.aweme_id)
assert.equal(found.productId,undefined)
assert.equal(found.cart,plan.cart)
assert.equal((await list([{...a,product_id:plan.product}]))[0].productId,plan.product)
for(const change of [
 {product_id:'12345'},{product_id:Number(plan.product)},{status_value:140},{status:{is_private:true}},{status:{in_reviewing:true}},
 {status:{is_delete:true}},{author:{unique_id:'account2'}},{desc:'轻薄 羽绒服 #穿搭'},{create_time:target+60},
 {timer:{public_time:target+60}},{anchor_info:{}},{anchor_info:{...a.anchor_info,name:'别的商品'}},{status:{with_goods:false}}
])assert.equal((await list([{...a,...change}])).length,0,JSON.stringify(change))
assert.equal((await list([a,{...a,aweme_id:'12345678'}])).length,0)
assert.equal((await list([a],[card,card])).length,0)
assert.equal((await list([a],[card.replace('00:12','00:10')])).length,0)
assert.equal((await list([a],[card.replace('09:00','09:01')])).length,0)
assert.equal((await list([a],[card],[{...plan,cart:null,product:null}])).length,0)
assert.equal((await list([{...a,status:{with_goods:false},anchor_info:{}}],[card],[{...plan,cart:null,product:null}])).length,1)
console.log('PASS published recovery. Repeated responses, missing and conflicting product, caption, time, duration, privacy, duplicates, account, no cart. No network.')
