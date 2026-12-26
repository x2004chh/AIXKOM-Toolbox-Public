import {test} from 'node:test';
import assert from 'node:assert/strict';
import {calendarGroups} from '../src/modules/douyin-publish/calendarGroups.js';

const submitted=r=>!!r.delivery&&!r.uncertain;
const rows=(a,times)=>times.map((time,i)=>({id:a*100+i+1,a,time:'2026-12-26T'+time,linked:a===0||i%2===0,delivery:'已自动核对定时'}));
test('calendar groups by account key, stable at identical times, with original order preserved',()=>{
  const all=[...rows(0,['06:00','09:00','12:00','15:00','18:00','21:00']),
    ...rows(2,['00:00','02:30','05:00','07:30','10:00','12:30','15:00','17:30','20:00','22:30'])];
  Object.assign(all[14],{delivery:'',armed:true,deferAt:'2026-12-26T00:05'});
  all.reverse();
  const before=structuredClone(all);
  const groups=calendarGroups(all,submitted);
  assert.deepEqual(groups.map(g=>[g.index,g.rows.length,g.linked,g.sent,g.deferred]),[[0,6,6,6,0],[2,10,5,9,1]]);
  assert.deepEqual(groups.map(g=>g.rows.filter(r=>r.time.endsWith('15:00')).length),[1,1]);
  assert.deepEqual(groups[0].rows.map(r=>r.id),[1,2,3,4,5,6]);
  assert.deepEqual(all,before);
  assert.deepEqual(calendarGroups([],submitted),[]);
});
test('each record contributes to one status, including when an authorization is blocked',()=>{
  const states=[{inFlight:true,uncertain:true},{checkingReceipt:true,uncertain:true},{retryReceipt:true},{armed:true,queued:true},{armed:true},{armed:true,waitingReceipt:true},{uncertain:true,canResume:true},{armed:true,deferAt:'next'},{},{delivery:'已提交'}];
  const [g]=calendarGroups(states.map((r,i)=>({...r,a:0,id:10-i,time:'09:00'})),submitted);
  assert.deepEqual([g.active,g.local,g.check,g.deferred,g.pending,g.sent],[4,1,2,1,1,1]);
  assert.deepEqual(g.rows.map(r=>r.id),[1,2,3,4,5,6,7,8,9,10]);
});
