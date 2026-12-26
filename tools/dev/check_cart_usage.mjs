// Offline fixture of a creator-management response. No launch, network or posting.
import assert from 'node:assert/strict'
import {readFileSync} from 'node:fs'
const source=readFileSync(new URL('../../src-tauri/src/douyin_publish/cart_scan.inc',import.meta.url),'utf8')
const scan=Function(source+';return cartUsage')()
const data={handle:'testing',since:1798128000}
function page(works,has_more=false){
 let done=false
 return {
   goto:async url=>assert.equal(url,'https://creator.douyin.com/creator-micro/content/manage'),
   waitForFunction:async()=>true,
   evaluate:async fn=>String(fn).includes('location.origin'),
   events:async()=>{if(!done){done=true;return []}
     return [{method:'Network.responseReceived',params:{response:{url:'https://creator.douyin.com/janus/douyin/creator/pc/work_list'},requestId:'1'}}]},
   cdp:async method=>{assert.equal(method,'Network.getResponseBody')
    return {body:JSON.stringify({status_code:0,has_more,aweme_list:works})}}
 }
}
const sample={author:{unique_id:data.handle},status:{with_goods:true},create_time:data.since+3600,desc:'上身展示'}
const works=Array.from({length:5},(_,i)=>({...sample,aweme_id:String(10001+i)}))
const response=await scan(page([...works,works[0],{...sample,aweme_id:'11111',status:{with_goods:false},product_id:'0'},
 {...sample,aweme_id:'22222',create_time:data.since-1}]),data)
assert.equal(response.items.length,5)
assert.equal(response.complete,true)
assert.equal((await scan(page(works,true),data)).complete,false)
assert.equal(await scan(page(works),{...data,handle:'another'}),null)
assert.equal((await scan(page([{...sample,aweme_id:'33333',status:{with_goods:false},anchor_info:{title_v1:'购物'},timer:{public_time:data.since+86400}}]),data)).items[0].scheduled,true)
assert.equal((await scan(page([{...sample,aweme_id:'55555',status:{}}]),data)).complete,false)
console.log('PASS: manual five, duplicate, non-cart, prior day, partial list, wrong profile, timer, unknown cart')

const receiptQuota=Function(source+';return receiptQuota')()
const doc={status_code:0,has_more:false,aweme_list:works}
assert.equal(receiptQuota([doc,doc],data).items.length,5)
assert.equal(receiptQuota([{...doc,has_more:true}],data),null)
assert.equal(receiptQuota([doc],{...data,handle:'another'}),null)
assert.equal(receiptQuota([],data),null)
console.log('PASS reuse verified receipt data, reject partial snapshots and wrong accounts')
