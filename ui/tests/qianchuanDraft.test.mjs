import test from 'node:test';
import assert from 'node:assert/strict';
import {draftSummary} from '../src/qianchuanDraft.js';

test('only full per-account evidence can flag a new plan for pause',()=>{
  const accounts=['first','second'],options={includeVideos:true,pauseWhenEmpty:true};
  const zeros=accounts.map(account_id=>({account_id,count:0,added:0}));
  const report={stage:'filled',selected_accounts:accounts,budget_verified:true,roi_verified:true,videos_complete:true,video_matches:zeros,pause_registered:true};
  assert.equal(draftSummary(report,accounts,options).status,'已登记，发布后核对暂停');
  assert.equal(draftSummary({...report,pause_registered:false},accounts,options).status,'已确认无视频，暂停待登记');
  for (const change of [{videos_complete:false},{video_matches:[zeros[0],zeros[0]]},{video_matches:[zeros[0]]},
    {video_matches:[zeros[0],{...zeros[1],count:null}]},{selected_accounts:['first']},{roi_verified:false}]) {
    assert.notEqual(draftSummary({...report,...change},accounts,options).status,'已登记，发布后核对暂停');
  }
  const material={...zeros[1],count:3,added:3};
  assert.deepEqual(draftSummary({...report,video_matches:[zeros[0],material]},accounts,options),{status:'草稿已核对',available:3,added:3});
  assert.equal(draftSummary({...report,video_matches:[zeros[0],{...material,added:null}]},accounts,options).status,'素材添加待核对');
});
