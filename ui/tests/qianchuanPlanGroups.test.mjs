import test from 'node:test';
import assert from 'node:assert/strict';
import {groupPlanName,planAccountGroups} from '../src/qianchuanPlanGroups.js';
import {batchFromReviews,newPlanProducts,restrictNewPlanDraft} from '../src/qianchuanCoverage.js';
import {batchRoster} from '../src/qianchuanRoster.js';
import {batchProgress,batchRunSelection,checkedBatch,checkedRegroup,rowSelection} from '../src/qianchuanWebBatchProgress.js';

const [x,m,shop]=['samplealpha1','demo002','shop'];
const actors=[x,m,shop].map(id=>({id,name:id}));
const plans=['20000000000001401','20000000000001502'];
const item=(id,statuses)=>({id,product_status:statuses.includes('covered')?'listed':'none',plan_ids:statuses.includes('covered')?plans:[],
  accounts:statuses.map((status,index)=>({id:actors[index].id,status,plan_ids:status==='covered'?[plans[index%2]]:[]}))});
const owner='1234567';

test('unchecked accounts share one plan, independent accounts keep selection order and get distinct display names',()=>{
  assert.deepEqual(planAccountGroups([x,m]),[{kind:'shared',ids:[x,m]}]);
  const groups=planAccountGroups([x,m,shop,x],[shop,x,'outside']);
  assert.deepEqual(groups,[{kind:'shared',ids:[m]},{kind:'independent',ids:[x]},{kind:'independent',ids:[shop]}]);
  assert.deepEqual(groups.map(group=>groupPlanName('86013 26.12.01 2号',group)),
    ['86013 26.12.01 2号','86013 26.12.01 2号 @'+x,'86013 26.12.01 2号 @'+shop]);
});

test('a verified gap defaults to adding a handle; only explicitly independent gaps become new plans',()=>{
  const missing=item('none',['missing','missing']), partial=item('one',['covered','missing']);
  const complete=item('both',['covered','covered']), blocked={...partial,id:'blocked',blocked:true};
  const list=[missing,partial,complete,blocked],authors=actors.slice(0,2);
  const options={owner,products:list,authors,excluded:new Set(),saved:{owner,items:list}};
  const joint=batchFromReviews(options);
  assert.deepEqual(joint.rows.map(r=>[r.id,r.target_account_ids]),[['none',[x,m]]]);
  assert.deepEqual(joint.repairs.map(r=>[r.id,r.repair_account_ids]),[['one',[m]]]);
  const split=batchFromReviews({...options,independentIds:[m]});
  assert.deepEqual(split.rows.map(r=>[r.id,r.target_account_ids]),[['none',[x,m]],['one',[m]]]);
  assert.deepEqual(split.repairs,[]);assert.deepEqual(split.pendingIds,['blocked']);assert.equal(split.covered,1);
  assert.deepEqual(newPlanProducts(list,authors,[m]).map(r=>r.id),['none','one']);
  const other=batchFromReviews({...options,independentIds:[x]});
  assert.deepEqual(other.repairs,[]);
  assert.deepEqual(other.rows.find(p=>p.id==='one').target_account_ids,[m]);
  assert.deepEqual(restrictNewPlanDraft(other,{owner,authors,rows:[{id:'one',target_account_ids:[x]}]}).rows,[]);
  const mirror=item('reverse',['missing','covered']);
  for(const alone of [[x],[m],[x,m]]){
    const result=batchFromReviews({...options,products:[mirror,complete],saved:{owner,items:[mirror,complete]},independentIds:alone});
    assert.deepEqual(result.rows.map(p=>[p.id,p.target_account_ids]),[['reverse',[x]]]);
    assert.deepEqual(result.repairs,[]);assert.equal(result.covered,1);
  }
  const unknown=item('unknown',['covered','review']);
  assert.deepEqual(batchFromReviews({...options,products:[unknown],saved:{owner,items:[unknown]},independentIds:[x]}).pendingIds,['unknown']);
});

test('three handles can route an independent gap to a new plan and another gap to existing-plan repair',()=>{
  const row=item('p',['covered','missing','missing']);
  const result=batchFromReviews({owner,products:[row],authors:actors,excluded:new Set(),saved:{owner,items:[row]},independentIds:[m]});
  assert.deepEqual(result.rows[0].target_account_ids,[m]);
  assert.deepEqual(result.repairs[0].repair_account_ids,[shop]);
  assert.deepEqual(result.repairs[0].existingAccounts.map(a=>a.id),[x]);
  assert.equal(result.total,1);
});

test('each plan checks only its targets for eligibility and mall access',()=>{
  const records={p:{account_id:owner,accounts_complete:true,requires_mall:true,
    accounts:[{id:x,eligible:true,mall:true},{id:m,eligible:true,mall:false},{id:shop,eligible:false,mall:false}]}};
  const select=(row,ids)=>batchRoster([row],records,[x,m,shop],true,owner,ids).rows[0];
  assert.deepEqual(select({id:'p'},[]).effective,[]);
  const independent=select({id:'p'},[x,m]);
  assert.deepEqual(independent.groups.map(g=>[g.ids,g.effective]),[[[shop],[]],[[x],[x]],[[m],[]]]);
  assert.deepEqual(independent.effective,[x]);
  assert.deepEqual(select({id:'p',target_account_ids:[x]},[x]).groups,[{kind:'independent',ids:[x],effective:[x]}]);
  assert.deepEqual(select({id:'p',target_account_ids:[]},[x]).effective,[]);
});

test('split limits, retries and skips use child IDs; duplicate sibling product IDs remain valid',()=>{
  const rows=[x,m].map(h=>({item_id:'tracking-'+h,product_id:'p',target_account_ids:[h],account_ids:[h],group_kind:'independent',status:'ready'}));
  const preview={batch_id:'batch',account_id:owner,account_ids:[x,m],independent_account_ids:[x,m],rows};
  assert.equal(checkedBatch(preview,owner,'batch'),preview);
  assert.deepEqual(batchRunSelection(rows,'99.99','199.98','custom','1'),{count:1,amount:99.99,payload:{expected_item_ids:[rows[0].item_id],run_limit:1}});
  assert.deepEqual(rowSelection([rows[1]]),{item_ids:[rows[1].item_id]});
  assert.deepEqual(rowSelection([rows[1]],true),{expected_item_ids:[rows[1].item_id]});
  const active={...preview,rows:[{...rows[0],status:'product_failed'},{...rows[1],status:'published',has_submission_evidence:true,plan_id:'12'}]};
  assert.equal(batchProgress(active).published.length,1);
  assert.deepEqual(batchProgress(active).failed.map(r=>r.item_id),[rows[0].item_id]);
  for(const broken of [[rows[0],rows[0]],[rows[0],{product_id:'another',status:'ready'}]])
    assert.throws(()=>checkedBatch({...preview,rows:broken},owner,'batch'),/重复/);
});

test('a previous selection is good only for its exact group when a product is split',()=>{
  const now=Date.now()/1000;
  const record=handles=>({product_id:'p',account_id:owner,status:'complete',cache_source:'legacy',source:'legacy_batch',
    evidence_at:now-10,expires_at:now+3600,evidence_scope:'selection',legacy_origin:'saved_selection',
    evidence_handles:handles,selection_ready:true,accounts:handles.map(id=>({id,eligible:null}))});
  const row=handles=>batchRoster([{id:'p'}],{p:record(handles)},[x,m],true,owner,[m]).rows[0];
  assert.deepEqual(row([x,m]).effective,[]);
  assert.deepEqual(row([m]).effective,[m]);
  assert.equal(row([m]).needsRetry,true);
});

test('saved regroup must match the confirmed plan rows and budget; submitted or deliberately skipped records stay intact',()=>{
  const frozen={item_id:'historic',product_id:'old',plan_id:'188123',plan_name:'86013',status:'published',account_ids:[x,m],has_submission_evidence:true,regroupable:false};
  const excluded={item_id:'skip',product_id:'off',status:'skipped',regroupable:false};
  const baseline={batch_id:'batch',account_id:owner,account_ids:[x,m],independent_account_ids:[],rows:[frozen,excluded]};
  const next={...baseline,independent_account_ids:[m],rows:[frozen,excluded,{item_id:'next',product_id:'new',status:'ready'}],budget:'300',daily_budget_total:'300',publishable_count:1};
  assert.equal(checkedRegroup(next,baseline,[m],next),next);
  assert.throws(()=>checkedRegroup(next,baseline,[x]),/分组/);
  assert.throws(()=>checkedRegroup({...next,rows:next.rows.slice(1)},baseline,[m]),/保留/);
  assert.throws(()=>checkedRegroup({...next,rows:[frozen,next.rows[2]]},baseline,[m]),/保留/);
  assert.throws(()=>checkedRegroup({...next,daily_budget_total:'600'},baseline,[m],next),/日预算/);
  assert.throws(()=>checkedRegroup({...next,rows:[frozen,excluded,{...next.rows[2],item_id:'different'}]},baseline,[m],next),/计划行/);
});
