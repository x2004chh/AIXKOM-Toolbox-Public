import test from 'node:test';
import assert from 'node:assert/strict';
import {batchRoster,rosterQueue,rosterSetKey,scopedRosterJob} from '../src/qianchuanRoster.js';

test('a shared choice uses exact eligible handles for each product',()=>{
  const products=['p1','p2','p3','p4'].map(id=>({id}));
  const x={id:'x',name:'样例',eligible:true},m={id:'m',name:'男装',eligible:true};
  const entry=accounts=>({accounts_complete:true,account_id:'12345',accounts});
  const catalog={p1:entry([x,m]),p2:entry([x,{...m,eligible:false}]),p3:entry([]),p4:{...entry([m]),accounts_complete:false}};
  const roster=batchRoster(products,catalog,['x','m']);
  assert.deepEqual(roster.productAccounts,{p1:['x','m'],p2:['x'],p3:[],p4:[]});
  assert.equal(roster.eligibleProducts,2);
  assert.deepEqual(roster.people.map(p=>[p.id,p.count]),[['x',2],['m',1]]);
});
test('unread, conflicting or duplicate account evidence cannot authorize a draft',()=>{
  const records={a:{accounts_complete:true,account_id:'12345',accounts:[{id:'x',eligible:true},{id:'x',eligible:true}]},
    b:{accounts_complete:true,account_id:'55443',accounts:[]}};
  const roster=batchRoster(['a','b','c'].map(id=>({id})),records,['x']);
  assert.deepEqual(roster.productAccounts,{a:[],b:[],c:[]});
  assert.equal(roster.owner,'');assert.equal(roster.ownerConflict,true);
});

test('two requested handles stay on the same plan and a partially eligible product is held back',()=>{
  const entry=accounts=>({accounts_complete:true,account_id:'12345',accounts});
  const first={id:'x',eligible:true},second={id:'m',eligible:true};
  const roster=batchRoster([{id:'a'},{id:'b'}],{a:entry([first,second]),b:entry([first])},['x','m'],true);
  assert.deepEqual(roster.productAccounts,{a:['x','m'],b:[]});
  assert.deepEqual(roster.rows[1].missing,['m']);
});
test('an API roster needs one confirmed mall handle among the exact eligible selection',()=>{
  const entry={accounts_complete:true,account_id:'12345',requires_mall:true,
    accounts:[{id:'x',eligible:true,mall:false},{id:'m',eligible:true,mall:true},{id:'third',eligible:true,mall:null}]};
  const check=picks=>batchRoster([{id:'p'}],{p:entry},picks,true).rows[0];
  assert.deepEqual(check(['x','m']).effective,['x','m']);
  assert.equal(check(['x','third']).missingMall,true);
  assert.deepEqual(check(['x','third']).effective,[]);
});

test('the actual chosen public handles can be reselected against a complete roster independently of unrelated accounts',()=>{
  const x={id:'samplealpha1',eligible:true},m={id:'demo002',eligible:true};
  const managed={id:'extra',eligible:null,reason:'投放即生效，当前未生效。'};
  const record={account_id:'12345',accounts_complete:false,roster_complete:true,accounts:[x,m,managed]};
  const resolve=(selected,changes={})=>batchRoster([{id:'p'}],{p:{...record,...changes}},selected,true).rows[0];
  const both=resolve([x.id,m.id]);
  assert.deepEqual(both.effective,[x.id,m.id]);assert.deepEqual(both.issues,[]);assert.equal(both.needsRetry,false);
  const extra=resolve([m.id,'extra']);
  assert.deepEqual(extra.effective,[]);assert.equal(extra.issues[0].reason,managed.reason);assert.equal(extra.needsRetry,true);
  assert.deepEqual(resolve([m.id]).effective,[m.id]);
  assert.deepEqual(resolve([]).effective,[]);
  assert.deepEqual(resolve([m.id],{roster_complete:false}).effective,[]);
  assert.equal(resolve(['missing']).issues[0].kind,'missing');
  assert.equal(resolve(['demo002'],{accounts:[x,m,{...m,id:'DEMO002'}]}).issues[0].kind,'duplicate');
  assert.deepEqual(resolve([x.id],{accounts:[x,m,{...m,id:'DEMO002'}]}).effective,[x.id]);
  assert.deepEqual(resolve([x.id],{accounts:[x,m,{id:'bad...',eligible:null}]}).effective,[]);
});

test('a confirmed platform skip is distinct from an unread product and never enables the selected pair',()=>{
  const negative={product_id:'p',account_id:'12345',product_outcome:'product_unavailable',status:'skipped',
    roster_complete:false,accounts:[],message:'商品为非卖品，暂不支持投放'};
  const result=batchRoster([{id:'p'},{id:'q'}],{p:negative,q:{...negative,product_id:'q',status:'failed'}},['x','m'],true);
  assert.equal(result.rows[0].productOutcome,'product_unavailable');
  assert.equal(result.rows[0].needsRetry,false);
  assert.equal(result.rows[1].productOutcome,'');
  assert.equal(result.rows[1].needsRetry,true);
  assert.deepEqual(result.productAccounts,{p:[],q:[]});
});

test('a previous batch only supplies its exact saved group, in either order',()=>{
  const accounts=[{id:'x',eligible:null},{id:'m',eligible:null}];
  const now=Date.now()/1000;
  const legacy={product_id:'p',account_id:'account',status:'complete',cache_source:'legacy',
    source:'legacy_batch',evidence_at:now-10,expires_at:now+3600,evidence_scope:'selection',legacy_origin:'saved_selection',
    evidence_handles:['m','x'],selection_ready:true,accounts};
  const result=(ids,change={})=>batchRoster([{id:'p'}],{p:{...legacy,...change}},ids,true,'account');
  const get=(ids,change={})=>result(ids,change).rows[0];
  const row=get(['x','m']);
  assert.deepEqual(row.effective,['x','m']);assert.equal(row.selectedProof,true);
  assert.equal(row.complete,false);assert.equal(row.needsRetry,false);assert.equal(row.previewOnly,true);assert.deepEqual(row.eligible,[]);
  assert.deepEqual(result(['x','m']).people.map(p=>[p.count,p.previousCount]),[[0,1],[0,1]]);
  const official=result(['m','x'],{legacy_origin:'official_selection',accounts:accounts.map(a=>({...a,eligible:true}))});
  assert.deepEqual(official.rows[0].effective,['m','x']);assert.equal(official.rows[0].previewOnly,false);
  assert.deepEqual(official.people.map(p=>[p.count,p.previousCount]),[[1,0],[1,0]]);
  for(const selected of [[],['x'],['x','other'],['x','m','extra']]){
    const changed=get(selected);assert.equal(changed.selectedProof,false);assert.deepEqual(changed.effective,[]);
    assert.deepEqual(changed.issues,[]);
  }
  for(const change of [{selection_ready:false},{legacy_origin:'unknown'},{cache_source:'attempt'},{account_id:'other'},{product_id:'other'},{evidence_handles:['m','m']},
    {expires_at:now-1},{evidence_at:now+60},{source:'web'},{status:'failed'},{evidence_at:now-86401},{legacy_origin:'official_selection'},{requires_mall:true},
    {accounts:[accounts[0],accounts[0]]},{accounts:[accounts[0],{...accounts[1],eligible:false}]},{accounts:[accounts[0],{...accounts[1],eligible:true}]},
    {accounts:[accounts[0],{...accounts[1],issue:'conflict'}]}])assert.deepEqual(get(['x','m'],change).effective,[]);
});

test('an expired failure stays out of automatic reads and blocks any older positive evidence',()=>{
  const catalog={good:{product_id:'good',account_id:'acc',status:'complete',roster_complete:true,cache_source:'local',accounts:[{id:'x',eligible:true}]},
    held:{product_id:'held',account_id:'acc',status:'failed',cache_source:'attempt',retry_after_at:1,accounts:[{id:'x',eligible:true}],roster_complete:true},
    live:{product_id:'live',account_id:'acc',status:'reading',inJob:true,accounts:[]},
    fresh:{product_id:'fresh',account_id:'acc',status:'complete',inJob:true,accounts_complete:true,accounts:[{id:'x',eligible:true}]}};
  const roster=batchRoster(['held','good','new','fresh','live'].map(id=>({id})),catalog,['x'],true);
  assert.deepEqual(rosterQueue(roster.rows),{saved:['good'],pending:['new'],read:['fresh'],held:['held'],running:['live']});
  assert.deepEqual(roster.productAccounts.held,[]);
});

test('progress is limited to the requested owner, handles and 106-product subset of 115',()=>{
  const rows=Array.from({length:115},(_,i)=>({product_id:String(i),status:'complete',account_id:'acc'}));
  const products=rows.slice(0,106).map(p=>p.product_id).reverse();
  const job={advertiser_id:'acc',job_id:'old',account_ids:['x','m'],state:'complete',rows};
  const current=scopedRosterJob(job,'acc',products,['m','x']);
  assert.equal(current.total,106);assert.equal(current.processed,106);
  assert.equal(rosterSetKey(products),rosterSetKey([...products].reverse()));
  assert.equal(scopedRosterJob(job,'other',products,['x','m']),null);
  assert.equal(scopedRosterJob(job,'',products,['x','m']),null);
  assert.equal(scopedRosterJob(job,'acc',products,['x']),null);
  assert.equal(scopedRosterJob({...job,account_ids:undefined},'acc',products,['x','m']),null);
  assert.equal(scopedRosterJob({...job,rows:[{...rows[0],account_id:'wrong'}]},'acc',products,['x','m']),null);
});
