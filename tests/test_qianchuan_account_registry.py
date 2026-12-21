import json
import sys
import tempfile
import time
import unittest
from contextlib import nullcontext
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from desktop import AppApi
from qianchuan_account_registry import accounts_for_handles, load_accounts, save_accounts


def setUpModule():
    import qianchuan_account_lookup as lookup
    import qianchuan_account_registry as registry
    from unittest.mock import patch
    fixtures = (
        dict(id='samplealpha1', name='示例账号甲', official_name='示例账号甲', verified_name=True),
        dict(id='demo002', name='示例账号乙', official_name='示例账号乙', verified_name=True),
    )
    for module in (lookup, registry):
        account_patch = patch.object(module, 'ACCOUNTS', fixtures)
        account_patch.start()
        unittest.addModuleCleanup(account_patch.stop)


class AccountRegistryTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root=Path(temp.name)
        self.app=AppApi(data_root=self.root)
        self.app._notify=Mock()
        self.db=self.app._qianchuan.database
        self.owner='1111111111111111'
        self.other='2222222222222222'
        self.pid='2000000000000002010'

    def call(self,action,**data):
        answer=self.app.qianchuan_workbench_lookup(action,{'owner':self.owner,**data})
        self.assertTrue(answer['ok'],answer)
        return answer['data']

    def test_manual_list_persists_per_owner_and_does_not_claim_an_official_identity(self):
        prior=self.call('accounts')['accounts']
        saved=self.call('save_accounts',accounts=[*prior,dict(id='@new_store',name='示例账号甲',official_name='示例账号甲',verified_name=True)])
        added=saved['accounts'][-1]
        self.assertEqual(added,dict(id='new_store',name='示例账号甲',official_name='',verified_name=False))
        reopened=AppApi(data_root=self.root)
        self.assertEqual(reopened.qianchuan_workbench_lookup('accounts',{'owner':self.owner})['data'],saved)
        self.assertEqual(len(load_accounts(self.db,self.other)),2)
        selected=reopened.qianchuan_lookup_settings('load',{'owner':self.owner})['data']['authors']
        self.assertEqual(selected,[a['id'] for a in saved['accounts']])
        self.assertTrue(reopened.qianchuan_lookup_settings('authors',{'owner':self.owner,'authors':['new_store']})['ok'])
        self.assertFalse(reopened.qianchuan_lookup_settings('authors',{'owner':self.other,'authors':['new_store']})['ok'])

    def test_default_list_can_be_used_before_login_and_explicit_empty_stays_empty(self):
        save_accounts(self.db,'',[dict(id='shared_choice')])
        self.assertEqual(load_accounts(self.db,self.owner)[0]['id'],'shared_choice')
        save_accounts(self.db,self.owner,[])
        save_accounts(self.db,'',[dict(id='new_default')])
        self.assertEqual(load_accounts(self.db,self.owner),[])
        self.assertEqual(load_accounts(self.db,self.other)[0]['id'],'new_default')
        save_accounts(self.db,self.owner,[dict(id='own_choice')])
        self.assertEqual(load_accounts(self.db,self.owner)[0]['id'],'own_choice')

    def test_invalid_or_duplicate_handles_preserve_previous_choices_and_selection(self):
        previous=save_accounts(self.db,self.owner,[dict(id='third')])
        for values in ([dict(id='THIRD'),dict(id='third')],[dict(id='https://example.com')],
                       [dict(id='not complete')],[dict(id='abc...')],[dict(id='')],
                       [dict(id='valid',name='line\nbreak')],[dict(id=str(n)) for n in range(101)]):
            with self.subTest(values=values), self.assertRaises(ValueError):
                save_accounts(self.db,self.owner,values)
            self.assertEqual(load_accounts(self.db,self.owner),previous)
        self.assertEqual(self.app.qianchuan_lookup_settings('load',{'owner':self.owner})['data']['authors'],['third'])

    def test_large_saved_list_does_not_select_more_than_thirty(self):
        save_accounts(self.db,self.owner,[dict(id='store_'+str(i)) for i in range(100)])
        self.assertEqual(len(load_accounts(self.db,self.owner)),100)
        self.assertEqual(len(self.app.qianchuan_lookup_settings('load',{'owner':self.owner})['data']['authors']),30)

    def test_removing_a_choice_does_not_change_persisted_batches_or_receipts(self):
        from qianchuan_workbench_batch import WorkbenchBatch
        save_accounts(self.db,self.owner,[dict(id='third'),dict(id='fourth')])
        queue=WorkbenchBatch(self.db)
        state=queue.preview(dict(advertiser_id=self.owner,product_ids=[self.pid],account_ids=['third','fourth'],budget=300,roi=7.99))
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='submitted' WHERE batch=?",(state['batch_id'],))
        before=queue.status(state['batch_id'])
        save_accounts(self.db,self.owner,[])
        self.assertEqual(queue.status(state['batch_id']),before)
        self.assertEqual({a['id'] for a in accounts_for_handles(self.db,self.owner,['third','fourth'])},{'third','fourth'})

    def snapshot(self,plans=None):
        rows=plans or []
        return dict(plans=rows,advertiser_id=self.owner,source='workbench_current_plans',complete=True,
                    lookup='product_filter',filter_product_ids=[self.pid],scope_verified=True,
                    total=len(rows),read_count=len(rows),scope='隔离的计划列表',captured_at=time.time())

    def test_custom_handles_pass_web_bridge_and_final_preflight(self):
        save_accounts(self.db,self.owner,[dict(id='third'),dict(id='fourth')])
        self.app._dedicated_reader.plan_relations=Mock(side_effect=lambda *a,**k:self.snapshot())
        with patch.object(self.app,'_workbench_access',return_value=nullcontext()):
            reply=self.app.qianchuan_workbench_lookup('scan',dict(expected_account_id=self.owner,
                         product_ids=[self.pid],account_ids=['third','fourth']))
        self.assertTrue(reply['ok'],reply)
        row=reply['data']['items'][0]
        self.assertEqual([(a['id'],a['status']) for a in row['accounts']],[('third','missing'),('fourth','missing')])
        result=self.app._final_product_plans(self.owner,[self.pid],['third','fourth'])
        self.assertEqual(result[self.pid]['action'],'new')
        self.assertEqual(result[self.pid]['preflight_zero']['account_ids'],['fourth','third'])
        # Saved batch handles remain checkable after removing the UI choices.
        save_accounts(self.db,self.owner,[])
        self.assertEqual(self.app._final_product_plans(self.owner,[self.pid],['third']) [self.pid]['action'],'new')

    def test_custom_handle_passes_import_and_authorized_api_lookup(self):
        save_accounts(self.db,self.owner,[dict(id='third',name='第三号')])
        file=self.root/'plans.csv'
        file.write_text('商品ID,计划ID,抖音号,广告账户ID,计划状态\n'+self.pid+',2000000000001273,third,'+self.owner+',已暂停\n',encoding='utf-8-sig')
        self.app._window=Mock()
        self.app._window.create_file_dialog.return_value=[str(file)]
        body=dict(expected_account_id=self.owner,product_ids=[self.pid],account_ids=['third'])
        imported=self.app.qianchuan_workbench_lookup('import',body)
        self.assertTrue(imported['ok'],imported)
        self.assertEqual(imported['data']['items'][0]['status'],'covered')
        client=Mock(advertiser_id=self.owner)
        client.plans.return_value=dict(items=[],complete=True,history_complete=True)
        self.app._qianchuan.clients={self.owner:client}
        self.app._qianchuan.primary=self.owner
        api=self.app.qianchuan('lookup_plans',dict(expected_advertiser_id=self.owner,product_ids=[self.pid],account_ids=['third']))
        self.assertTrue(api['ok'],api)
        self.assertEqual(api['data']['items'][0]['accounts'][0]['id'],'third')
        self.assertEqual(api['data']['items'][0]['status'],'missing')

    def test_bound_preflight_read_retries_through_desktop_and_batch_without_double_submission(self):
        from qianchuan_workbench_batch import WorkbenchBatch
        from qianchuan_web_plans import IncompleteProductResult
        from test_qianchuan_workbench_batch import FakePlatform
        save_accounts(self.db,self.owner,[dict(id='third')])
        platform=FakePlatform()
        platform.account=self.owner
        self.app._dedicated_reader.plan_relations=Mock(side_effect=[
            IncompleteProductResult(self.owner,self.pid,'原商品查询的结果还未完整显示。'),self.snapshot()])
        queue=WorkbenchBatch(self.db,platform.prepare,platform.view,final_plans=self.app._final_product_plans)
        state=queue.preview(dict(advertiser_id=self.owner,product_ids=[self.pid],account_ids=['third'],budget=300,roi=7.99))
        with patch('qianchuan_workbench_batch.time.sleep') as sleep:
            result=queue.publish(state['batch_id'])
        self.assertEqual(result['counts'],{'published':1})
        self.assertEqual(platform.submitted,[self.pid])
        self.assertEqual(self.app._dedicated_reader.plan_relations.call_count,2)
        sleep.assert_called_once_with(8)


if __name__=='__main__':
    unittest.main()
