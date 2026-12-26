// Offline fixture only. No network, user files, live browser, or video input.
import {readFileSync} from 'node:fs';
import {strict as assert} from 'node:assert';
import vm from 'node:vm';
const read = name => readFileSync(new URL('../../src-tauri/src/douyin_publish/'+name,import.meta.url),'utf8');
const identity=read('identity.inc');
assert(!identity.includes('/upload')&&!identity.includes('page.click'));
function build(code) {
  return new vm.Script('(async()=>{'+code+'\n})()');
}
build(identity+read('ego.inc'));
const script=build(identity+'\nreply(identity)');
async function observe(body,expected=null,origin='https://creator.douyin.com') {
 let result;
 const page={
  goto:async url=>assert.equal(url,'https://creator.douyin.com/creator-micro/home'),
  waitForFunction:async()=>true,
  evaluate:async(fn,arg)=>fn(arg)
 };
 const createTaskSpace=async(name,{profileId})=>{
  assert.equal(profileId,'Profile 3');
  return {page:label=>{assert.equal(label,'p1');return page}};
 };
 await script.runInNewContext({createTaskSpace,document:{body:{innerText:body}},location:{origin},expected,taskName:'fixture',index:2,console:{log:s=>{result=JSON.parse(s.split('AIX_RESULT=')[1])}}});
 return result;
}
assert.deepEqual(await observe('测试昵称\n抖音号：demo_3'),{ok:true,handle:'demo_3',nickname:'测试昵称'});
assert.equal((await observe('测试昵称\n抖音号:\ndemo_3','demo_3')).ok,true);
assert.equal((await observe('测试昵称\n抖音号：demo_3','different')).ok,false);
assert.equal((await observe('扫码登录')).ok,false);
assert.equal((await observe('测试昵称\n抖音号：demo_3',null,'https://example.org')).ok,false);
assert.equal((await observe('测试昵称\n抖音号：\n请选择登录方式')).ok,false);
console.log('PASS 6 offline identity cases. No browser or publishing API used.');
