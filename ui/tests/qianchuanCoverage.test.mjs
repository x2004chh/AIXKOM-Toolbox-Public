import test from 'node:test';
import assert from 'node:assert/strict';
import {batchFromReviews,newPlanProducts,planAction,restrictNewPlanDraft,selectedCoverage} from '../src/qianchuanCoverage.js';

const x={id:'samplealpha1',name:'示例账号甲'},m={id:'demo002',name:'示例账号乙'};
const a='2000000000000001601',b='2000000000000001702',c='2000000000000001803';
function answer(xIds,mIds){
  return {accounts:[{...x,status:xIds.length?'covered':'missing',plan_ids:xIds},
    {...m,status:mIds.length?'covered':'missing',plan_ids:mIds}]};
}

test('accounts in different plans cover the same product without a common plan',()=>{
  const split=selectedCoverage(answer([a,c],[b]),[x,m]);
  assert.equal(split.status,'covered');
  assert.equal(split.layout,'分属不同计划');
  assert.deepEqual(split.accounts.map(row=>row.plan_ids),[[a,c],[b]]);
  assert.equal(selectedCoverage(answer([a,b],[b,c]),[x,m]).layout,'有共同覆盖的计划');
});
test('each selected account keeps its own status; missing evidence stays under review',()=>{
  assert.equal(selectedCoverage(answer([a],[]),[x,m]).status,'partial');
  assert.equal(selectedCoverage(answer([a],[]),[m]).status,'missing');
  assert.equal(selectedCoverage(answer([a],[]),[x]).status,'covered');
  const stale=answer([a],[b]);
  stale.accounts[0].plan_ids=[];
  assert.equal(selectedCoverage(stale,[x,m]).status,'review');
  assert.equal(selectedCoverage({accounts:[{...m,status:'missing',plan_ids:[b]}]},[m]).status,'review');
});

test('one new plan for two uncovered handles, repair either single gap, skip coverage in any plans',()=>{
  const blank={id:'1',status:'missing',product_status:'none',accounts:[x,m].map(actor=>({...actor,status:'missing',plan_ids:[]}))};
  const existing={...blank,id:'2',...answer([a],[]),productPlans:{status:'listed',ids:[a]}};
  const both={...blank,id:'3',...answer([a],[b])};
  const unknown={...blank,id:'4',blocked:true};
  assert.deepEqual(newPlanProducts([blank,existing,both,unknown],[x,m]),[blank]);
  assert.deepEqual(newPlanProducts([blank,existing],[m]),[blank]);
  assert.deepEqual(newPlanProducts([blank],[]),[]);
  const thirdOnly={...blank,product_status:'listed',plan_ids:[c],coverage_account_ids:[x.id,m.id]};
  assert.deepEqual([blank,existing,{...existing,...answer([],[b])},both,{...both,...answer([a],[a])},unknown,thirdOnly].map(p=>planAction(p,[x,m])),
    ['new','repair','repair','skip','skip','review','new']);
  assert.equal(planAction(existing,[m]),'repair');
  assert.equal(planAction({...thirdOnly,accounts:blank.accounts.slice(0,1)},[x]),'review');
  const partial=batchFromReviews({owner:'a',authors:[m],products:[existing],excluded:new Set(),saved:{owner:'a',items:[existing]}});
  assert.deepEqual(partial.repairs[0].existingAccounts.map(h=>h.id),[x.id]);
});

test('existing product plans require missing evidence for every registered handle before a new joint plan',()=>{
  const y={id:'NewThree'},z={id:'fourth'};
  const missing=h=>({...h,status:'missing',plan_ids:[]});
  const three=[x,m,y],four=[...three,z];
  const row={id:'one',product_status:'listed',plan_ids:[c],accounts:[x,m].map(missing),
    coverage_accounts:four.map(missing),coverage_account_ids:four.map(h=>h.id)};
  assert.equal(planAction(row,[x,m]),'new');
  assert.equal(planAction(row,[m,y,z]),'new');
  assert.equal(planAction({...row,coverage_accounts:three.map(missing)},[x,m]),'review');
  assert.equal(planAction({...row,coverage_accounts:[...three.map(missing),{...z,status:'review',plan_ids:[]}]},[x,m]),'review');
  assert.equal(planAction({...row,coverage_accounts:[...three.map(missing),{...z,status:'missing'}]},[x,m]),'review');
  assert.equal(planAction({...row,coverage_accounts:[...three.map(missing),{...z,status:'covered',plan_ids:[c]}]},[x,m]),'repair');
  assert.equal(planAction({...row,coverage_accounts:[...row.coverage_accounts,{...m,status:'covered',plan_ids:[b]}]},[x,m]),'review');
  assert.equal(planAction({...row,coverage_account_ids:three.map(h=>h.id)},[x,z]),'review');
  for(const scope of [undefined,[],['Bad...'],[x.id,m.id,x.id.toUpperCase()]]){
    assert.equal(planAction({...row,coverage_account_ids:scope},[x,m]),'review');
  }
  const past={...row,coverage_account_ids:three.map(h=>h.id),coverage_accounts:three.map(missing)};
  const opts={owner:'a',authors:[x,m],excluded:new Set(),products:[{id:row.id}],saved:{owner:'a',items:[past]}};
  assert.deepEqual(batchFromReviews({...opts,registeredIds:four.map(h=>h.id)}).pendingIds,['one']);
  assert.deepEqual(batchFromReviews({...opts,registeredIds:three.map(h=>h.id.toLowerCase())}).rows.map(p=>p.id),['one']);
  assert.deepEqual(newPlanProducts([past],[x,m],[m.id],four.map(h=>h.id)),[]);
});

test('imported catalog uses exact ID intersections, selected handles, advertiser and durable exclusions',()=>{
  const item=id=>({id,status:'missing',product_status:'none',accounts:[x,m].map(h=>({...h,status:'missing',plan_ids:[]}))});
  const opts={owner:'shop-a',authors:[x,m],products:[{id:'one',product_code:'0123'},{id:'two'},{id:'three'},{id:'five'}],
    excluded:new Set(['three']),saved:{owner:'shop-a',at:10,items:['one','two','three','four'].map(item)},
    imported:{owner:'shop-b',at:20,items:[item('five')]}};
  let batch=batchFromReviews(opts);
  assert.deepEqual(batch.rows.map(p=>p.id),['one','two']);
  assert.equal(batch.rows[0].product_code,'0123');
  assert.deepEqual(batch.pendingIds,['five']);
  assert.equal(batch.total,3);
  batch=batchFromReviews({...opts,products:[]});assert.equal(batch.total,0);
  batch=batchFromReviews({...opts,owner:''});assert.equal(batch.rows.length,0);
  batch=batchFromReviews({...opts,authors:[]});assert.equal(batch.rows.length,0);
});

test('an export cannot erase a known plan, and incomplete, split coverage or conflicting evidence never creates a candidate',()=>{
  const free={id:'one',status:'missing',product_status:'none',accounts:[x,m].map(h=>({...h,status:'missing',plan_ids:[]}))};
  const listed={...free,status:'covered',product_status:'listed',plan_ids:[a,b],...answer([a],[b])};
  const saved={owner:'a',at:5,items:[listed]}, file={owner:'a',source:'import',at:10,items:[free]};
  const opts={owner:'a',authors:[x,m],products:[{id:free.id}],excluded:new Set()};
  assert.equal(batchFromReviews({...opts,saved,imported:file}).covered,1);
  assert.equal(batchFromReviews({...opts,imported:file}).rows.length,1);
  assert.equal(batchFromReviews({...opts,imported:{...file,items:[{...free,accounts:[free.accounts[0]]}]}}).rows.length,0);
  assert.equal(batchFromReviews({...opts,imported:file,current:{owner:'a',at:20,items:[{...free,blocked:true}]}}).rows.length,0);
  assert.equal(batchFromReviews({...opts,imported:{...file,items:[listed]},saved:{...saved,at:10,items:[free]}}).covered,1);
  const split=batchFromReviews({...opts,saved:{...saved,items:[{...listed,...answer([a],[])}]},
    imported:{...file,items:[{...listed,...answer([],[b])}]}});
  assert.equal(split.covered,1);assert.equal(split.repairs.length,0);
});

test('current and saved prepare actions keep only their eligible IDs under the latest owner and handle evidence',()=>{
  const free=id=>({id,product_status:'none',...answer([],[])});
  const partial=id=>({id,product_status:'listed',plan_ids:[a],...answer([a],[])});
  const saved={owner:'shop',at:10,items:[partial('one'),free('two'),free('three'),free('four')]};
  const file={owner:'shop',source:'import',at:11,items:[free('one'),partial('two'),free('three')]};
  const opts={owner:'shop',authors:[x,m],products:saved.items.map(r=>({id:r.id,product_code:'SKU'+r.id})),excluded:new Set(),saved,imported:file};
  const batch=batchFromReviews(opts);
  const prepareFrom=record=>restrictNewPlanDraft(batch,{owner:record.owner,authors:[x,m],rows:newPlanProducts(record.items,[x,m])});
  const fileDraft=prepareFrom(file);
  assert.deepEqual(fileDraft.rows.map(p=>p.id),['three']);
  assert.deepEqual(prepareFrom(saved).rows.map(p=>p.id),['three','four']);
  assert.equal(fileDraft.rows[0].product_code,'SKUthree');
  assert.equal(prepareFrom({...file,owner:''}),null);
  assert.equal(prepareFrom({...file,owner:'another'}),null);
  assert.equal(restrictNewPlanDraft(batch,{...fileDraft,authors:[x]}),null);
  const live={owner:'shop',at:12,items:[{id:'three',product_status:'listed',plan_ids:[a,b],...answer([a],[b])}]};
  const changed=batchFromReviews({...opts,current:live});
  assert.deepEqual(changed.rows.map(p=>p.id),['four']);
  assert.deepEqual(restrictNewPlanDraft(changed,fileDraft).rows,[]);
});

test('each displayed finding uses the routed evidence, including older confirmed plans retained against a newer export inside a mixed review',()=>{
  const opts={owner:'owner',authors:[x,m],excluded:new Set(),products:['one','two','three','four'].map(id=>({id}))};
  const covered={id:'one',source:'web',source_scope:'官方计划视图',product_status:'listed',plan_ids:[a,b],...answer([a],[b])};
  const priorPartial={...covered,id:'two',...answer([a],[])};
  const fileMissing={source:'import',source_scope:'本机表格',product_status:'none',plan_ids:[],...answer([],[])};
  const saved={owner:'owner',source:'web',at:1,items:[covered,priorPartial]};
  const current={owner:'owner',source:'mixed',at:3,items:[{...fileMissing,id:'one'},
    {...fileMissing,id:'two',product_status:'listed',plan_ids:[b],...answer([],[b])},
    {...fileMissing,id:'three',source:'api',source_scope:'开放平台'}]};
  const batch=batchFromReviews({...opts,current,saved});
  const [first,second,third,last]=batch.findings;
  assert.deepEqual(batch.rows.map(p=>p.id),['three']);assert.equal(batch.covered,2);assert.deepEqual(batch.pendingIds,['four']);
  assert.equal(first.covered,true);assert.equal(first.evidence,covered);assert.deepEqual(first.sources,['web']);assert.equal(first.scope,'官方计划视图');
  assert.equal(second.covered,true);assert.deepEqual(new Set(second.sources),new Set(['import','web']));
  assert.deepEqual(selectedCoverage(second.evidence,[x,m]).accounts.map(actor=>actor.plan_ids),[[a],[b]]);
  assert.deepEqual(third.create,[x.id,m.id]);assert.deepEqual(third.sources,['api']);assert.equal(third.scope,'开放平台');
  assert.equal(last.evidence,null);assert.deepEqual(last.sources,[]);assert.equal(last.pending,true);
});
