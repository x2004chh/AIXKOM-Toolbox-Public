import test from 'node:test';
import assert from 'node:assert/strict';
import {actionProgress,activityLabels,batchConsentScope,batchLastStop,batchProgress,batchPublishPayload,batchRemainingTarget,batchRunSelection,checkedBatch,itemActionHistory} from '../src/qianchuanWebBatchProgress.js';

const rows=Array.from({length:106},(_,i)=>({product_id:String(3800000000000000000n+BigInt(i)),status:'ready',has_submission_evidence:false}));
const snapshot={batch_id:'batch-a',account_id:'owner',rows,started:true,publishable_count:106,
  receipt_pending_count:0,submission_evidence_count:0,can_reconcile:false};
test('live action labels use exact field values, observed account identity and scoped video counts',()=>{
  const names=new Map([['a','当前名']]);
  assert.deepEqual(actionProgress('setting_option',{label:'智能优惠券',value:false}),{title:'设置智能优惠券',info:['目标值 关闭']});
  assert.deepEqual(actionProgress('filling_field',{label:'综合营销 ROI',value:'7.99'}),{title:'填写综合营销 ROI',info:['填入值 7.99']});
  assert.deepEqual(actionProgress('adding_account',{account_id:'a',account_name:'官方显示名',current:1,total:2,loaded:88},names).info,
    ['官方显示名（@a）','第 1 / 2 个号']);
  assert.deepEqual(actionProgress('selecting_video',{account_id:'a',current:1,loaded:3,selected:0,page:2},names).info,
    ['当前名（@a）','第 1 条视频','第 2 页','已加载 3 条视频','已核实选中 0 条视频']);
  assert.deepEqual(actionProgress('reading_videos',{loaded:0,selected:0}).info,[]);
  assert.deepEqual(actionProgress('reading_videos',{account_id:'a',loaded:4,total:7,page:1}).info,['@a','第 1 页','已加载 4 / 7 条视频']);
  assert.deepEqual(actionProgress('selecting_accounts',{current:0,total:2}).info,['当前选号 0 / 2 个']);
  assert.deepEqual(actionProgress('confirming_conflict',{label:'取消投放互斥，保留本款草稿'}),{title:'取消投放互斥，保留本款草稿',info:[]});
  assert.deepEqual(actionProgress('selecting_video',{account_id:'a',current:4,total:2,page:-2,loaded:'9',selected:false}).info,['@a']);
  assert.deepEqual(actionProgress('submitting',undefined),{title:activityLabels.submitting,info:[]});
  assert.deepEqual(actionProgress('new_unsupported_phase',{label:'其他数据'}),{title:'',info:[]});
});
test('the operation history includes only reported actions of the current item and never synthesizes completed steps',()=>{
  const row={item_id:'a',product_id:'p'};
  const phases=['preparing_draft','opening_product','searching_product','selecting_product','reading_accounts','selecting_accounts','adding_account','confirming_accounts',
    'verifying_accounts','setting_option','filling_field','filling_settings','opening_materials','opening_videos','reading_videos','selecting_video','confirming_videos',
    'verifying_videos','closing_materials','verifying_draft','checking_product','submitting','confirming_conflict','checking_receipt','pausing_plan','checking_pause'];
  const steps=phases.map((phase,i)=>({phase,at:1800000000+i}));
  assert.deepEqual(itemActionHistory({...row,steps:[{phase:'loading_batch'},...steps,{phase:'deferred'},{phase:'unknown'}]},row),steps);
  assert.ok(phases.every(p=>activityLabels[p]));
  for(const bad of [{...row,item_id:'b'},{...row,product_id:'other'},{product_id:row.product_id},{}])
    assert.deepEqual(itemActionHistory({...bad,steps},row),[]);
  assert.deepEqual(itemActionHistory(row,row),[]);
});
test('a started flag and draft preparation do not constitute a pending receipt',()=>{
  const p=batchProgress({...snapshot,activity:{phase:'checking_plans',plans_read:12,plans_total:69}});
  assert.equal(p.evidence,0);assert.equal(p.receipts.length,0);assert.equal(p.unsubmitted.length,106);assert.equal(p.inconsistent,false);
  const failed=batchProgress({...snapshot,rows:[{...rows[0],status:'needs_draft',message:'完整商品 ID 未回显'},...rows.slice(1)]});
  assert.equal(failed.blocked.length,1);assert.equal(failed.blocked[0].product_id,rows[0].product_id);
  assert.equal(failed.unsubmitted.length,106);assert.equal(failed.published.length,0);
});
test('reservations and actual acknowledged plans are counted separately',()=>{
  const r=[{...rows[0],status:'sending',has_submission_evidence:true},{...rows[1],status:'published_pause_pending',has_submission_evidence:true,plan_id:'123'},
    {...rows[2],status:'published',has_submission_evidence:true,plan_id:'456'},{...rows[3],status:'skipped',recheck_kind:'accounts'},rows[4]];
  const a=batchProgress({rows:r,publishable_count:1,submission_evidence_count:3,receipt_pending_count:2,can_reconcile:true});
  assert.equal(a.evidence,3);assert.equal(a.receipts.length,2);assert.equal(a.published.length,2);
  assert.equal(a.unsubmitted.length,2);assert.equal(a.blocked.length,1);assert.equal(a.inconsistent,false);
  assert.equal(batchProgress({...snapshot,can_reconcile:true}).inconsistent,true);
  assert.equal(batchProgress({...snapshot,receipt_pending_count:4}).inconsistent,true);
  assert.equal(batchProgress({...snapshot,publishable_count:2}).inconsistent,true);
});
test('recovery uses the exact merchant, batch and unique full product IDs returned by status',()=>{
  assert.equal(checkedBatch(snapshot,'owner','batch-a'),snapshot);
  assert.throws(()=>checkedBatch(snapshot,'another','batch-a'),/其他广告账户/);
  assert.throws(()=>checkedBatch(snapshot,'owner','batch-b'),/批次编号/);
  assert.throws(()=>checkedBatch({...snapshot,rows:[rows[0],rows[0]]},'owner','batch-a'),/重复/);
  assert.throws(()=>checkedBatch({rows:[]},'owner','batch-a'),/批次编号/);
  assert.deepEqual(checkedBatch({rows:[]},'owner',''),{rows:[]});
});

test('unrestricted confirmation preserves every ordered ID and does not send a limit',()=>{
  const result=batchRunSelection(rows,'300','31800');
  assert.deepEqual(result,{count:106,amount:31800,payload:{expected_product_ids:rows.map(r=>r.product_id)}});
});
test('a cap confirms only the displayed prefix and its exact starting daily budget',()=>{
  const custom=batchRunSelection(rows,'99.99','10598.94','custom','7');
  assert.equal(custom.amount,699.93);
  assert.deepEqual(custom.payload,{expected_product_ids:rows.slice(0,7).map(r=>r.product_id),run_limit:7});
  const three=batchRunSelection(rows,'300','31800','three');
  assert.equal(three.amount,900);
  assert.deepEqual(three.payload,{expected_product_ids:rows.slice(0,3).map(r=>r.product_id),run_limit:3});
  assert.deepEqual(batchRunSelection(rows.slice(0,1),'300','300','three').payload,{expected_product_ids:[rows[0].product_id],run_limit:1});
});
test('invalid or excessive custom limits and inconsistent saved budgets cannot reach the publish bridge',()=>{
  for(const quantity of ['',0,-1,'1.5','1e2',' 3','3a','107','99999999999999999999'])
    assert.ok(batchRunSelection(rows,'300','31800','custom',quantity).error);
  for(const [unit,total] of [[null,31800],['300.001',31800],[300,'31000'],[300,0]])
    assert.ok(batchRunSelection(rows,unit,total,'three').error);
});

test('twenty handled products stay counted after a cancelled delivery conflict is separated from retryable failures',()=>{
  const fixture=rows.map((r,i)=>({...r,item_id:'tracking-'+i,
    status:i<8?'published':i<18?'product_failed':i<20?'delivery_conflict':i===20?'needs_draft':'ready',
    has_submission_evidence:i<8,previously_attempted:i<20}));
  const data={rows:fixture,publishable_count:86,failed_count:10,conflict_count:2,submission_evidence_count:8,receipt_pending_count:0};
  const state=batchProgress(data);
  assert.equal(state.inconsistent,false);assert.equal(state.processed,20);
  assert.equal(state.failed.length,10);assert.equal(state.queue.length,86);assert.equal(state.conflicts.length,2);
  assert.ok(state.conflicts.every(row=>!state.failed.includes(row) && !state.queue.includes(row)));
  const retry=fixture.map((r,i)=>i===8?{...r,status:'sending',has_submission_evidence:true}:r);
  const inFlight=batchProgress({...data,rows:retry,failed_count:9,submission_evidence_count:9,receipt_pending_count:1});
  assert.equal(inFlight.processed,20);assert.equal(inFlight.inconsistent,false);
  const historical={...fixture[18],status:'needs_draft',message:'千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。'};
  const restored=batchProgress({...data,conflict_count:undefined,rows:fixture.map((r,i)=>i===18?historical:r)});
  assert.equal(restored.processed,20);assert.equal(restored.conflicts.length,2);assert.equal(restored.inconsistent,false);
  const authoritative=batchProgress({...data,conflict_count:1,publishable_count:87,rows:fixture.map((r,i)=>i===18?historical:r)});
  assert.equal(authoritative.conflicts.length,1);assert.equal(authoritative.inconsistent,false);
  assert.ok(batchProgress({...data,conflict_count:0}).inconsistent);
});

test('a separate conflict attempt reports its actual shared outage only when the backend marks this exact item as the last halt',()=>{
  const common='已取消千川的互斥确认，本款尚未发布。';
  const row={item_id:'c',product_id:'p',status:'delivery_conflict',message:common};
  assert.equal(batchLastStop({rows:[row],last_stop_item_id:'c'}),null);
  const stopped={...row,message:common+' 本次单独处理未完成。千川网页登录已过期。'};
  assert.equal(batchLastStop({rows:[stopped],last_stop_item_id:''}),null);
  assert.deepEqual(batchLastStop({rows:[stopped],last_stop_item_id:'c'}),{row:stopped,reason:'千川网页登录已过期。',conflict:true});
  const ordinary={...row,status:'needs_draft',message:'千川要求确认投放互斥。尚未核实是否已取消。'};
  const a=batchProgress({rows:[ordinary]});assert.deepEqual(a.queue,[ordinary]);assert.deepEqual(a.conflicts,[]);
  const mixed={...ordinary,message:'千川要求确认投放互斥。本款已退出官方确认窗口，尚未发布。',plan_id:'188123',has_submission_evidence:true};
  assert.equal(batchProgress({rows:[mixed]}).conflicts.length,0);
});

test('one run starts with unsubmitted plans, retries the previous failures once, and includes historical conflicts only on consent',()=>{
  const restored={...snapshot,budget:'300',remaining_count:95,remaining_with_conflicts_count:96,failed_count:10,conflict_count:1,
    publishable_count:86,daily_budget_total:'25800',retry_daily_budget_total:'3000',conflict_daily_budget_total:'300',
    rows:rows.map((r,i)=>({...r,item_id:'plan-'+i,status:i<9?'published':i<19?'product_failed':i===76?'delivery_conflict':'ready',
      has_submission_evidence:i<9,merchant_excluded:i===80})),submission_evidence_count:9};
  const p=batchProgress(restored),plain=batchRemainingTarget(restored,p,false),permitted=batchRemainingTarget(restored,p,true);
  assert.equal(plain.rows.length,95);assert.equal(plain.total,'28500.00');
  assert.equal(permitted.rows.length,96);assert.equal(permitted.total,'28800.00');
  const queued=p.queue.filter(r=>!r.merchant_excluded);
  assert.deepEqual(plain.rows,[...queued,...p.failed]);assert.deepEqual(permitted.rows,[...queued,...p.failed,...p.conflicts]);
  const all=batchRunSelection(permitted.rows,300,permitted.total);
  assert.deepEqual(batchPublishPayload('publish_remaining',all,true),{expected_item_ids:permitted.rows.map(r=>r.item_id),accept_delivery_conflicts:true});
  const no=batchRunSelection(plain.rows,300,plain.total);
  assert.deepEqual(batchPublishPayload('publish_remaining',no,false),{expected_item_ids:plain.rows.map(r=>r.item_id)});
  const partial=batchRunSelection(permitted.rows,300,permitted.total,'custom',87);
  assert.equal(partial.count,87);assert.equal(partial.amount,26100);assert.equal(partial.payload.run_limit,87);
  assert.deepEqual(partial.payload.expected_item_ids.slice(-2),p.failed.slice(0,2).map(r=>r.item_id));
  assert.equal(batchRemainingTarget({...restored,remaining_count:94},p,false).total,null);
  assert.equal(batchRemainingTarget({...restored,retry_daily_budget_total:'3300'},p,true).total,null);
});

test('a conflict-only selection supports any subset of distinct plan IDs, including different plans for one product',()=>{
  const c=['aa','bb','cc'].map((item_id,i)=>({item_id,product_id:'one-product',status:'delivery_conflict',account_ids:['account-'+i]}));
  const chosen=batchRunSelection(c,'99.99','299.97','selected','',['cc','aa']);
  assert.deepEqual(chosen,{count:2,amount:199.98,payload:{expected_item_ids:['aa','cc']}});
  assert.equal(batchPublishPayload('resolve_conflicts',chosen,false),null);
  assert.equal(batchPublishPayload('resolve_conflicts',chosen,'true'),null);
  assert.deepEqual(batchPublishPayload('resolve_conflicts',chosen,true),{expected_item_ids:['aa','cc'],accept_delivery_conflicts:true});
  for(const invalid of [[],['missing'],['aa','aa']])assert.ok(batchRunSelection(c,'99.99','299.97','selected','',invalid).error);
  assert.ok(batchRunSelection(c,'99.99','200.00','selected','',['aa','cc']).error);
  for(const action of ['publish','resume','retry_failed','publish_remaining']){
    assert.deepEqual(batchPublishPayload(action,chosen,false),chosen.payload);
    assert.equal(batchPublishPayload(action,chosen,true).accept_delivery_conflicts,true);
  }
  const b={batch_id:'batch-a',account_id:'owner',rows:c,budget:'99.99',roi:8};
  const scope=batchConsentScope(b,'resolve_conflicts',chosen);
  for(const change of [{batch_id:'b'},{account_id:'other'},{budget:'120'},{roi:6},{rows:[{...c[0],account_ids:['other']},...c.slice(1)]}]){
    assert.notEqual(scope,batchConsentScope({...b,...change},'resolve_conflicts',chosen));
  }
  assert.notEqual(scope,batchConsentScope(b,'resume',chosen));
  assert.notEqual(scope,batchConsentScope(b,'resolve_conflicts',batchRunSelection(c,'99.99','299.97')));
});
