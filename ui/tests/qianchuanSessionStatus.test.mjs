import test from 'node:test';
import assert from 'node:assert/strict';
import {sessionStatus,sessionFault,resolvedSessionFault,sessionProfileBusy,webConnectionLabel} from '../src/qianchuanSessionStatus.js';

const snapshot=(catalog,qianchuan)=>({kind:'dedicated',ready:{catalog,qianchuan},expired:{catalog:false,qianchuan:false},verified_at:{catalog:10,qianchuan:20}});
const login={code:'login_required',write_state:'none'};

test('a pending or unrecognized catalog page does not expire a separate advertiser session',()=>{
  const s={...snapshot(false,true),login_open:true,login_kind:'catalog',reason:'wrong global reason',
    verification:{catalog:{code:'page_loading',message:'商品栏正在读取',pending:true},qianchuan:{message:''}}};
  assert.equal(sessionStatus(s,'shop').message,'商品栏正在读取');
  assert.equal(sessionStatus(s,'shop').expired,false);
  assert.equal(sessionStatus(s,'qianchuan').ready,true);
  assert.equal(sessionStatus(s,'qianchuan').message,'');
  assert.equal(sessionStatus({...s,expired:{catalog:true}},'shop').expired,true);
});

test('only a fresh positive verification of the matching business clears its login banner',()=>{
  const before=snapshot(false,false),fault=sessionFault(login,'shop',before,{});
  assert.equal(resolvedSessionFault(fault,snapshot(false,true),{qianchuan:1}),false);
  assert.equal(resolvedSessionFault(fault,snapshot(true,false),{}),true);
  const alreadyReady=sessionFault(login,'shop',snapshot(true,true),{catalog:2});
  assert.equal(resolvedSessionFault(alreadyReady,snapshot(true,true),{catalog:2}),false);
  assert.equal(resolvedSessionFault(alreadyReady,{...snapshot(true,true),verified_at:{catalog:11}},{catalog:2}),true);
  assert.equal(resolvedSessionFault(alreadyReady,snapshot(true,true),{catalog:3}),true);
});

test('authorization issues and unresolved writes cannot be dismissed by another login check',()=>{
  assert.equal(sessionFault({code:'permission_required'},'shop',snapshot(false,false),{}),null);
  assert.equal(sessionFault({...login,write_state:'unknown'},'qianchuan',snapshot(false,false),{}),null);
  assert.equal(sessionFault(login,undefined,snapshot(false,false),{}),null);
});

test('a profile lock overrides stale readiness and expiration and never prompts a merchant to log in again',()=>{
  const oldMessage='抖店或千川的专用窗口正由另一份工具箱占用。';
  for(const verification of [{code:'session_busy',profile_busy:true},{code:'session_busy',message:oldMessage}]){
    const current=sessionStatus({...snapshot(true,true),expired:{qianchuan:true},verification:{qianchuan:verification}},'qianchuan');
    assert.equal(current.ready,false);assert.equal(current.expired,false);assert.equal(current.profileBusy,true);
    assert.match(webConnectionLabel(current,'A','A'),/另一份工具箱/);
  }
  assert.equal(sessionProfileBusy({code:'session_busy',message:'当前会话正在处理本批任务'}),false);
  assert.equal(sessionProfileBusy({code:'session_busy',profile_busy:false,message:oldMessage}),false);
  assert.equal(webConnectionLabel(sessionStatus(snapshot(false,true),'qianchuan'),'A','A'),'已就绪 · 投放户 A');
  assert.equal(webConnectionLabel(sessionStatus(snapshot(true,true),'qianchuan'),'B','A'),'已登录其他投放户 B');
});
