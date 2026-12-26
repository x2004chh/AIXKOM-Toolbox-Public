import {test} from 'node:test';
import assert from 'node:assert/strict';
import {timingMode, quotaWarnings, timersSummary, forecast} from '../src/modules/douyin-publish/timingMode.js';

const draft = {time:'2026-12-25T06:00', a:0, linked:true, currentPeriod:false};
const label = row => timingMode({...draft,...row})?.[1];

test('workbench timing distinguishes estimates, authorizations, confirmed timers and uncertain submissions',()=>{
  assert.equal(label({time:''}),undefined);
  assert.equal(label({delivery:'已自动核对定时 · 商品 ID 未核实'}),'平台定时');
  assert.equal(label({armed:true,queued:true}),'已授权排队');
  assert.equal(label({armed:true,queued:true,waitingReceipt:true}),'等待核对');
  assert.equal(label({retryReceipt:true}),'等待自动核对');
  assert.equal(label({}),'预计平台定时');
  assert.equal(label({expired:true}),'时间已过');
  assert.equal(label({localDue:true}),'预计软件定时');
  assert.equal(label({confirmed:true,localDue:true}),'预计软件定时');
  assert.equal(label({armed:true,expired:true}),'软件定时');
  assert.equal(label({armed:true,canResume:true,uncertain:true}),'软件定时');
  assert.equal(label({inFlight:true,immediate:true}),'提交中');
  assert.equal(label({checkingReceipt:true}),'核对中');
  assert.equal(label({delivery:'交接未确认',uncertain:true}),'待核对');
  assert.equal(label({canResume:true,uncertain:true}),'待继续');
  for(const delivery of ['平台提示定时成功','已自动核对定时','已人工核对定时']){
    assert.equal(label({delivery,localDue:true}),'平台定时');
    assert.equal(label({delivery,expired:true}),'平台定时');
  }
  assert.equal(label({delivery:'已自动核对发布',immediate:true}),'软件定时');
  assert.equal(label({delivery:'已发布 · 商品 ID 未核实'}),'已发布');
});

test('six linked clips share four slots now and two after reset',()=>{
  const account={name:'测试账号',cfg:{quota:{tier:4}},quota:{freeNow:4,freeNext:10,resetTomorrow:true}};
  const rows=Array.from({length:6},(_,i)=>({...draft,id:i}));
  const v={accounts:[account],rows,rolloverAt:'2026-12-25T00:05'};
  assert.match(quotaWarnings(v,rows)[0],/6 条.*先提交 4 条.*12-25 00:05 起自动续交 2 条.*原发布时间不变/);
  assert.deepEqual(quotaWarnings(v,rows.slice(0,4)),[]);
  rows[0].linked=false;
  rows[1].armed=true;
  rows[1].deferAt=v.rolloverAt;
  v.armedCount=2;
  assert.deepEqual(quotaWarnings(v,rows),[]);
  assert.equal(label(rows[1]),'待跨天续交');
  assert.equal(timersSummary(v),'待跨天续交 1 条 · 软件定时 1 条');
  account.quota.freeNow=0;
  rows[2].time='2026-12-25T00:01';
  rows[2].localAfterReset=true;
  rows[3].time='2026-12-24T22:10';
  rows[4].delivery='已自动核对定时';
  assert.match(quotaWarnings(v,rows)[0],/续交 1 条.*到点提交 1 条.*1 条名额不足/);
  account.quota.resetTomorrow=false;
  assert.match(quotaWarnings(v,rows)[0],/3 条名额不足/);
});

test('five manual cart posts leave five slots; software timers also spend one',()=>{
 const account=(freeNow)=>({name:'男装',cfg:{quota:{tier:4}},quota:{freeNow,freeNext:10,resetTomorrow:true}});
 const v={accounts:[account(5),account(1)],rolloverAt:'2026-12-25T00:05'};
 const rows=Array.from({length:6},(_,i)=>({...draft,time:'2026-12-24T'+(12+i)+':00',id:i,localDue:i<2}));
 const input=rows.concat([{...rows[5],id:9,a:1},{...rows[5],id:10,linked:false},{...draft,id:12},{...draft,id:13,localAfterReset:true},{...draft,id:14,noQuota:true,time:''}]);
 const result=forecast(v,input);
 assert.deepEqual(result.map(r=>timingMode(r)?.[1]),['预计软件定时','预计软件定时','预计平台定时','预计平台定时','预计平台定时','名额不足','预计平台定时','预计平台定时','预计跨天续交','预计软件定时','名额不足']);
 assert.equal(rows[0].forecast,undefined);
 assert.equal(forecast(v,rows.reverse()).find(x=>x.id===5).forecast,'skip');
});
