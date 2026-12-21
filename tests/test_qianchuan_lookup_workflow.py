import sys
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from desktop import AppApi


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


class LookupWorkflow(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root=Path(temp.name)
        self.app=AppApi(data_root=self.root)
        self.a='1111111111111111'
        self.b='2222222222222222'
        self.pid='2000000000000002010'
        self.row={'id':self.pid,'name':'样衣','product_code':'86013'}

    def test_live_codes_survive_code_free_lists_and_manual_corrections_are_reversible(self):
        from qianchuan_product_styles import record_shop_read
        other='2000000000000002322'
        plain=[{'id':self.pid,'name':'样衣'},{'id':other,'name':'打底'}]
        write=self.app.qianchuan_lookup_settings
        write('catalog',dict(owner=self.a,items=plain,label='在售'))
        self.app._dedicated_reader.catalog=Mock(return_value=dict(complete=True,total=2,
            items=[{**plain[0],'product_code':'008A+08K'},plain[1]]))
        refreshed=write('refresh_codes',dict(owner=self.a,product_ids=[self.pid,other]))
        self.assertTrue(refreshed['ok'],refreshed)
        self.assertGreater(refreshed['data']['styles'][other]['checked_at'],0)
        self.assertEqual(refreshed['data']['styles'][self.pid]['code'],'008A+08K')
        self.assertEqual(write('catalog',dict(owner=self.a,items=plain,label='只含名称'))['data']['items'][0]['product_code'],'008A+08K')
        write('correct_codes',dict(owner=self.a,changes={self.pid:'001 A'}))
        reopened=AppApi(data_root=self.root).qianchuan_lookup_settings
        self.assertEqual(reopened('load',dict(owner=self.a))['data']['catalog']['items'][0]['product_code'],'001 A')
        reopened('correct_codes',dict(owner=self.a,changes={self.pid:''}))
        self.assertEqual(reopened('load',dict(owner=self.a))['data']['catalog']['items'][0]['product_code'],'008A+08K')
        with self.assertRaises(ValueError):
            record_shop_read(self.app._qianchuan.database,dict(complete=False,total=2,items=plain[:1]))
        record_shop_read(self.app._qianchuan.database,dict(complete=True,total=2,items=plain),checked_at=1)
        self.assertEqual(reopened('load',dict(owner=self.a))['data']['catalog']['items'][0]['product_code'],'008A+08K')

    def test_scope_roundtrip_and_intentional_reuse(self):
        write=self.app.qianchuan_lookup_settings
        put=write('catalog',{'owner':self.a,'label':'售卖中','items':[self.row]})
        self.assertTrue(put['ok'])
        write('authors',{'owner':self.a,'authors':['demo002']})
        write('product_ids',{'owner':self.a,'product_ids':[self.pid]})
        self.assertFalse(write('catalog',{'owner':self.a,'label':'损坏的清单','items':[{'id':int(self.pid)}]})['ok'])
        seed=dict(owner=self.a,label='旧清单',captured_at=100,if_absent=True,items=[])
        self.assertEqual(write('catalog',seed)['data'],put['data'])
        reopened=AppApi(data_root=self.root).qianchuan_lookup_settings
        prior=reopened('load',{'owner':self.a})['data']
        self.assertEqual(prior['catalog']['items'],[self.row])
        self.assertEqual(prior['authors'],['demo002'])
        self.assertEqual(prior['product_ids'],[self.pid])
        b=reopened('load',{'owner':self.b})['data']
        self.assertIsNone(b['catalog'])
        self.assertEqual(b['other_lists'][0]['owner'],self.a)
        self.assertIsNone(b['authors'])
        self.assertEqual(reopened('reuse',{'owner':self.b,'from_owner':self.a})['data'],prior['catalog'])
        reopened('catalog',{'owner':self.b,'label':'售卖中','items':[]})
        self.assertEqual(reopened('load',{'owner':self.b})['data']['catalog']['items'],[])
        self.assertEqual(prior,reopened('load',{'owner':self.a})['data'])
        self.assertEqual(reopened('catalog',{**seed,'owner':''})['data']['updated_at'],100)

    def test_campaign_switches_persist_explicit_choices_per_owner_and_merge_concurrent_fields(self):
        call=self.app.qianchuan_lookup_settings
        seed={'smart_coupon':'off','aigc_creative':'on','commission':'on'}
        self.assertEqual(call('load',{'owner':self.a})['data']['campaign_switches'],{})
        self.assertEqual(call('campaign_switches',dict(owner=self.a,changes=seed,if_absent=True))['data']['campaign_switches'],seed)
        choices={'smart_coupon':'keep','aigc_creative':'off','commission':'keep'}
        with ThreadPoolExecutor(max_workers=3) as pool:
            work=[pool.submit(call,'campaign_switches',dict(owner=self.a,changes={key:value})) for key,value in choices.items()]
            self.assertTrue(all(job.result()['ok'] for job in work))
        call('campaign_switches',dict(owner=self.a,changes=seed,if_absent=True))
        again=AppApi(data_root=self.root).qianchuan_lookup_settings
        self.assertEqual(again('load',{'owner':self.a})['data']['campaign_switches'],choices)
        self.assertEqual(again('load',{'owner':self.b})['data']['campaign_switches'],{})
        self.assertEqual(again('campaign_switches',dict(owner=self.b,changes={'commission':'off'}))['data']['campaign_switches'],{'commission':'off'})
        for changes in ({}, {'commission':True}, {'auto_accounts':'on'}, {'aigc_creative':'unknown'}):
            self.assertFalse(again('campaign_switches',dict(owner=self.a,changes=changes))['ok'])
        self.assertFalse(again('campaign_switches',dict(owner='',changes=seed))['ok'])
        self.assertEqual(again('load',{'owner':self.a})['data']['campaign_switches'],choices)
        tick=again('load',{'owner':self.a})['data']['campaign_revision']+2
        def click(changes,when):
            return again('campaign_switches',dict(owner=self.a,changes=changes,selected_at=when))
        self.assertTrue(click({'smart_coupon':'off'},tick)['ok'])
        self.assertEqual(click({'smart_coupon':'on'},tick-1)['data']['campaign_switches']['smart_coupon'],'off')
        self.assertEqual(click({'aigc_creative':'on'},tick-1)['data']['campaign_switches']['aigc_creative'],'on')
        self.assertFalse(click({'smart_coupon':'on'},True)['ok'])

    def test_authorized_plan_lookup_matches_across_plans_without_creation_catalog(self):
        client=Mock(advertiser_id=self.a)
        self.app._qianchuan.clients={self.a:client}
        self.app._qianchuan.primary=self.a
        self.app._notify=Mock()
        def plan(plan_id,handle,status):
            aid='3000001001' if handle=='demo002' else '3000001002'
            return dict(id=plan_id,products=[self.pid],accounts=[aid],detail_complete=True,whole_shop=False,
                        account_profiles={aid:dict(id=aid,handle=handle)},status=status,
                        coverage=[dict(product_id=self.pid,account_id=aid,mall=None)])
        rows=[plan('9000001001','demo002','DISABLE'),plan('9000001002','samplealpha1','DELIVERY_OK')]
        client.plans.return_value=dict(items=rows,complete=True,history_complete=True)
        body=dict(expected_advertiser_id=self.a,shop_products=[self.row],account_ids=['demo002','samplealpha1'])
        def lookup():
            reply=self.app.qianchuan('lookup_plans',body)
            self.assertTrue(reply['ok'],reply)
            self.assertEqual(reply['data']['advertiser_id'],self.a)
            return reply['data']['items'][0]
        self.assertEqual(lookup()['status'],'covered')
        self.assertEqual(lookup()['repair_options'],[])
        rows.pop()
        self.assertEqual(lookup()['status'],'partial')
        self.assertTrue(lookup()['repair_hint'])
        rows[0]['account_profiles']={}
        self.assertEqual(lookup()['status'],'review')
        rows.clear()
        client.plans.return_value['complete']=False
        self.assertEqual(lookup()['status'],'review')
        self.assertFalse(self.app.qianchuan('lookup_plans',{**body,'expected_advertiser_id':self.b})['ok'])
        client.catalog.assert_not_called()
        self.assertEqual(self.app._notify.call_args_list[0].args[0],'商品计划查漏结束')

    def test_exclusions_survive_catalog_changes_restarts_and_exact_link_reuse(self):
        from qianchuan_lookup_library import lookup_payload
        other='2000000000000002111'
        absent='2000000000000002212'
        other_row={**self.row,'id':other}
        def action(kind,**values):
            response=self.app.qianchuan_lookup_settings(kind,{'owner':self.a,**values})
            self.assertTrue(response['ok'],response)
            return response['data']
        action('catalog',items=[self.row,other_row],label='售卖中')
        self.assertEqual(action('exclude',product_ids=[self.pid,self.pid,absent])['changed'],2)
        self.assertFalse(self.app.qianchuan_lookup_settings('exclude',dict(owner=self.a,product_ids=[other,'bad']))['ok'])
        self.assertEqual(action('exclude',product_ids=[self.pid])['changed'],0)
        for rows in ([other_row],[self.row,other_row]):
            action('catalog',items=rows,label='更新')
        self.app=AppApi(data_root=self.root)
        raw=action('load')
        self.assertEqual(raw['catalog']['items'],[self.row,other_row])
        self.assertEqual({p['id'] for p in raw['excluded_products']},{self.pid,absent})
        self.assertEqual(action('reuse',owner=self.b,from_owner=self.a,include_exclusions=True)['excluded_products'],raw['excluded_products'])
        self.assertEqual(lookup_payload(self.app._qianchuan.database,{'shop_products':[self.row,other_row]})['shop_products'],[other_row])
        with self.assertRaisesRegex(ValueError,'均已排除'):
            lookup_payload(self.app._qianchuan.database,{'product_ids':[self.pid]})
        self.assertEqual(action('restore',product_ids=[self.pid])['changed'],1)
        self.assertEqual([p['id'] for p in action('load')['excluded_products']],[absent])

    def test_overlapping_exclusions_do_not_overwrite_each_other(self):
        write=self.app.qianchuan_lookup_settings
        write('load',{'owner':self.a})
        with ThreadPoolExecutor(max_workers=2) as pool:
            tasks=[pool.submit(write,'exclude',{'owner':self.a,'product_ids':[pid]})
                   for pid in (self.pid,'2000000000000002111')]
            self.assertTrue(all(job.result()['ok'] for job in tasks))
        self.assertEqual(len(write('load',{'owner':self.b})['data']['excluded_products']),2)

    def test_offline_review_keeps_account_and_original_timestamp_when_a_subset_is_retried(self):
        from qianchuan_lookup_library import save_review
        plan='2000000000001273'
        actor={'id':'demo002','name':'男装'}
        row={'id':self.pid,'name':'样衣','status':'review','accounts':[{**actor,'status':'review','plan_ids':[]}],
             'product_plans':{'status':'listed','plan_ids':[plan]}}
        extra={**row,'id':'2000000000000002111'}
        result={'items':[row,extra],'accounts':[actor],'scope':'本次计划列表','advertiser_id':self.a}
        save_review(self.app._qianchuan.database,result,captured_at=100)
        save_review(self.app._qianchuan.database,{**result,'items':[row]},captured_at=120)
        load=lambda owner:self.app.qianchuan_lookup_settings('load',{'owner':owner})['data']['last_review']
        self.assertEqual(load('')['at'],100)
        self.assertEqual(load(self.a)['items'][0]['plan_ids'],[plan])
        self.assertIsNone(load(self.b))

    def test_attributed_plan_file_is_available_to_batch_after_restart_without_replacing_live_review(self):
        from qianchuan_lookup_library import save_review
        other='2000000000000002111'
        actor={'id':'demo002','name':'男装'}
        row={'id':self.pid,'status':'missing','accounts':[{**actor,'status':'missing','plan_ids':[]}],
             'product_plans':{'status':'none','plan_ids':[]}}
        original={'items':[row],'accounts':[actor],'advertiser_id':self.a,'scope':'计划视图'}
        save_review(self.app._qianchuan.database,original,captured_at=10)
        file=self.root/'计划明细.csv'
        file.write_text('商品ID,计划ID,抖音号,广告账户ID,计划状态\n'+self.pid+',2000000000001273,demo002,'+self.a+',已暂停\n',encoding='utf-8-sig')
        self.app._window=Mock()
        self.app._window.create_file_dialog.return_value=[str(file)]
        data={'product_ids':[self.pid,other],'account_ids':['demo002'],'expected_account_id':self.a}
        result=self.app.qianchuan_workbench_lookup('import',data)
        self.assertTrue(result['ok'],result)
        self.assertEqual(result['data']['file_owner'],self.a)
        load=AppApi(data_root=self.root).qianchuan_lookup_settings
        state=load('load',{'owner':self.a})['data']
        self.assertEqual(state['last_review']['at'],10)
        record=state['plan_import']
        self.assertEqual((record['owner'],record['source']),(self.a,'import'))
        self.assertEqual([(p['id'],p['status'],p['product_status']) for p in record['items']],
                         [(self.pid,'covered','listed'),(other,'missing','none')])
        self.assertIsNone(load('load',{'owner':self.b})['data']['plan_import'])
        self.assertFalse(self.app.qianchuan_workbench_lookup('import',{**data,'expected_account_id':self.b})['ok'])

    def test_auxiliary_product_only_file_keeps_confirmed_plan_and_leaves_other_products_pending(self):
        other='2000000000000002111'
        file=self.root/'商品计划.csv'
        file.write_text('商品ID,计划ID,广告账户ID,计划状态\n'+self.pid+',2000000000001273,'+self.a+',已暂停\n',encoding='utf-8-sig')
        self.app._window=Mock()
        self.app._window.create_file_dialog.return_value=[str(file)]
        payload={'expected_account_id':self.a,'shop_products':[self.row,{'id':other}]}
        result=self.app.compare_qianchuan_plan_file(payload)
        self.assertTrue(result['ok'],result)
        self.assertTrue(result['data']['batch_review_saved'])
        saved=self.app.qianchuan_lookup_settings('load',{'owner':self.a})['data']['plan_import']
        self.assertEqual([r['product_status'] for r in saved['items']],['listed','review'])
        file.write_text('商品ID,计划ID,计划状态\n'+self.pid+',2000000000001273,已暂停\n',encoding='utf-8-sig')
        unscoped=self.app.compare_qianchuan_plan_file(payload)
        self.assertTrue(unscoped['ok'])
        self.assertFalse(unscoped['data']['batch_review_saved'])
        self.assertEqual(unscoped['data']['items'][0]['status'],'matched')
        self.assertEqual(self.app.qianchuan_lookup_settings('load',{'owner':self.a})['data']['plan_import'],saved)

    def test_supplement_updates_only_queried_products_and_keeps_older_row_times(self):
        from qianchuan_lookup_library import save_review
        other='2000000000000002111'
        actor={'id':'demo002','name':'男装'}
        row={'id':self.pid,'status':'missing','accounts':[{**actor,'status':'missing','plan_ids':[]}],
             'product_plans':{'status':'none','plan_ids':[]}}
        old={'advertiser_id':self.a,'accounts':[actor],'items':[row]}
        save_review(self.app._qianchuan.database,old,100)
        save_review(self.app._qianchuan.database,{**old,'items':[{**row,'id':other}]},120,supplement=True)
        saved=self.app.qianchuan_lookup_settings('load',{'owner':self.a})['data']['last_review']
        self.assertEqual([(r['id'],r['checked_at']) for r in saved['items']],[(self.pid,100),(other,120)])

    def test_dual_bridge_starts_both_reads_and_keeps_workbench_when_api_limited(self):
        import time
        gate=threading.Barrier(2,timeout=4)
        def web(actors,product_ids,expected_account_id):
            self.assertEqual(expected_account_id,self.a)
            gate.wait()
            return dict(plans=[],advertiser_id=self.a,source='workbench_current_plans',complete=True,
                        lookup='plan_index',scope_verified=True,total=0,read_count=0,scope='登录后台范围',captured_at=time.time())
        def api(action,payload):
            self.assertEqual(action,'lookup_plans')
            self.assertEqual(payload['expected_advertiser_id'],self.a)
            gate.wait()
            return dict(items=[dict(id=self.pid,accounts=[dict(id='demo002',status='review',reason='频控',plan_ids=[])])],
                        advertiser_id=self.a,complete=False,rate_limited=True,warnings=['40100'],scope='API 范围')
        from unittest.mock import patch
        with patch.object(self.app._dedicated_reader,'plan_relations',side_effect=web),patch.object(self.app._local_oauth,'dispatch_service',side_effect=api),patch.object(self.app,'_notify') as notice:
            reply=self.app.qianchuan_workbench_lookup('dual',dict(shop_products=[self.row],account_ids=['demo002'],expected_account_id=self.a))
            self.assertTrue(reply['ok'],reply)
            self.assertEqual(reply['data']['items'][0]['status'],'missing')
            self.assertTrue(reply['data']['rate_limited'])
            self.assertIn('千川后台',reply['data']['source_scopes'])
            notice.assert_called_once()

    def test_last_product_check_uses_one_exact_web_search_and_no_api_for_resolved_rows(self):
        from qianchuan_account_lookup import accounts
        self.app._qianchuan.primary=self.a
        actors=accounts()
        ids=[a['id'] for a in actors]
        snapshot=dict(source='workbench_current_plans',advertiser_id=self.a,complete=True,scope_verified=True,
                      lookup='product_filter',filter_product_ids=[self.pid],total=0,read_count=0,captured_at=1,plans=[])
        reader=self.app._dedicated_reader.plan_relations=Mock(return_value=snapshot)
        api=self.app._local_oauth.dispatch_service=Mock()
        for i,action in enumerate(['new','repair','skip']):
            if i:
                actor=dict(handle=ids[i-1])
                snapshot['plans'].append(dict(plan_id=str(991111110+i),advertiser_id=self.a,status='active',
                    products=[self.pid],products_complete=True,accounts=[actor],accounts_complete=True,
                    relations=[dict(product_id=self.pid,account=actor)],relations_complete=True))
                snapshot.update(total=i,read_count=i)
            self.assertEqual(self.app._final_product_plans(self.a,[self.pid],ids),{self.pid:action})
            self.assertEqual(reader.call_count,i+1)
            reader.assert_called_with(actors,[self.pid],self.a,single_product_only=True)
            api.assert_not_called()
        with self.assertRaisesRegex(ValueError,'一个完整商品'):
            self.app._final_product_plans(self.a,[self.pid,'2000000000000002434'],ids)
        self.assertEqual(reader.call_count,3)

    def test_last_web_check_never_uses_connected_api_to_replace_inconclusive_results(self):
        from qianchuan_account_lookup import accounts
        from qianchuan_web_plans import ProductFilterUnavailable
        from qianchuan_webview2 import SessionError
        self.app._qianchuan.primary=self.a
        actors=accounts()
        ids=[a['id'] for a in actors]
        actor={'handle':ids[0]}
        plan=dict(plan_id='991111110',advertiser_id=self.a,status='active',products=[self.pid],products_complete=True,
                  accounts=[actor],accounts_complete=False,relations=[dict(product_id=self.pid,account=actor)],relations_complete=False)
        snapshot=dict(source='workbench_current_plans',advertiser_id=self.a,complete=True,scope_verified=True,
                      lookup='product_filter',filter_product_ids=[self.pid],total=1,read_count=1,captured_at=1,plans=[plan])
        reader=self.app._dedicated_reader.plan_relations=Mock(return_value=snapshot)
        members=[dict(actors[0],status='review',plan_ids=[]),dict(actors[1],status='covered',plan_ids=['991111111'])]
        row=dict(id=self.pid,accounts=members,product_plans=dict(status='listed',plan_ids=['991111111']))
        response=dict(advertiser_id=self.a,complete=False,items=[row])
        api=self.app._local_oauth.dispatch_service=Mock(return_value=response)
        def check():
            return self.app._final_product_plans(self.a,[self.pid],ids)[self.pid]
        self.assertEqual(check()['action'],'review')
        reader.assert_called_once()
        api.assert_not_called()

        for member in members:
            member.update(status='missing',plan_ids=[])
        row['product_plans']=dict(status='none',plan_ids=[])
        response.update(complete=True)
        self.assertEqual(check()['action'],'review')
        reader.side_effect=ProductFilterUnavailable('缺少商品 ID 搜索入口。')
        with self.assertRaisesRegex(RuntimeError,'缺少商品 ID'):
            check()
        response.update(complete=False,rate_limited=True,warnings=['千川接口已限流'])
        with self.assertRaisesRegex(RuntimeError,'缺少商品 ID'):
            check()
        self.assertEqual((reader.call_count,api.call_count),(4,0))

        reader.side_effect=SessionError('登录已过期',code='login_required')
        with self.assertRaisesRegex(SessionError,'登录已过期'):
            check()
        reader.side_effect=None
        snapshot['advertiser_id']=self.b
        with self.assertRaisesRegex(SessionError,'广告账户'):
            check()
        api.assert_not_called()

    def test_web_current_plans_preserve_incomplete_status_and_network_errors_without_api(self):
        from qianchuan_account_lookup import accounts
        from qianchuan_webview2 import SessionError
        self.app._qianchuan.primary=self.a
        actors=accounts()
        ids=[a['id'] for a in actors]
        snapshot=dict(source='workbench_current_plans',advertiser_id=self.a,complete=True,scope_verified=True,
                      lookup='plan_index',total=0,read_count=0,captured_at=1,plans=[])
        reader=self.app._dedicated_reader.plan_relations=Mock(return_value=snapshot)
        api=self.app._local_oauth.dispatch_service=Mock(side_effect=AssertionError('网页登录不能使用 API'))
        progress=Mock()
        self.assertEqual(self.app._current_product_plans(self.a,[self.pid],ids,on_progress=progress),{self.pid:'new'})
        reader.assert_called_once_with(actors,[self.pid],self.a,on_progress=progress)
        snapshot['complete']=False
        self.assertEqual(self.app._current_product_plans(self.a,[self.pid],ids),{self.pid:'review'})
        for error in (OSError('网络断开'),SessionError('网页尚未登录',code='login_required',kind='qianchuan')):
            reader.side_effect=error
            with self.assertRaises(type(error)) as caught:
                self.app._current_product_plans(self.a,[self.pid],ids)
            self.assertIs(caught.exception,error)
        api.assert_not_called()

    def test_saved_web_batch_roster_does_not_fall_back_when_web_is_not_ready(self):
        from qianchuan_webview2 import SessionError
        self.app._qianchuan.primary=self.a
        jobs=self.app._account_jobs
        jobs.api_reader=Mock(side_effect=AssertionError('不能消耗 API 查询'))
        jobs.reader=Mock(side_effect=SessionError('网页尚未登录',code='login_required',kind='qianchuan'))
        result=self.app._saved_batch_rosters(self.a,[self.pid],['demo002'],force_refresh=True)
        self.assertEqual(result[self.pid]['status'],'failed')
        self.assertEqual(result[self.pid]['source'],'web')
        self.assertEqual(result[self.pid]['accounts'],[])
        jobs.reader.assert_called_once_with(self.pid,self.a)
        jobs.api_reader.assert_not_called()
        jobs.reader.side_effect=None
        jobs.reader.return_value=dict(product_id=self.pid,account_id=self.a,accounts_complete=True,
                                    accounts=[dict(id='demo002',name='男装',eligible=True,mall=True)])
        result=self.app._saved_batch_rosters(self.a,[self.pid],['demo002'],force_refresh=True)
        self.assertEqual(result[self.pid]['status'],'complete')
        jobs.api_reader.assert_not_called()

    def test_incomplete_web_rows_preserve_retry_type_only_for_the_acknowledged_product(self):
        from qianchuan_account_lookup import accounts
        from qianchuan_web_plans import IncompleteProductResult,ProductFilterUnavailable
        actors=[a['id'] for a in accounts()]
        self.app._qianchuan.primary=self.a
        reader=self.app._dedicated_reader.plan_relations=Mock()
        api=self.app._local_oauth.dispatch_service=Mock()
        bound=IncompleteProductResult(self.a,self.pid,'官方列表未显示完整的行数或明确的空结果。')
        reader.side_effect=bound
        with self.assertRaises(IncompleteProductResult) as caught:
            self.app._final_product_plans(self.a,[self.pid],actors)
        self.assertIs(caught.exception,bound)
        for error in (IncompleteProductResult(self.b,self.pid,'页面变化。'),
                      IncompleteProductResult(self.a,'2000000000000002434','商品变化。'),ProductFilterUnavailable('没有搜索入口。')):
            reader.side_effect=error
            with self.assertRaises(RuntimeError):
                self.app._final_product_plans(self.a,[self.pid],actors)
        api.assert_not_called()

    def test_dual_conflict_and_other_advertiser_cannot_authorize_work(self):
        from qianchuan_account_lookup import ACCOUNTS
        from qianchuan_lookup_sources import parallel_lookup
        m,x='demo002','samplealpha1'
        def result(owner,records):
            accounts=[dict(id=aid,status=state,plan_ids=plans) for aid,(state,plans) in records.items()]
            return dict(advertiser_id=owner,complete=True,items=[dict(id=self.pid,accounts=accounts,repair_options=[])])
        a=result(self.a,{m:('covered',['911111111']),x:('review',[])})
        b=result(self.a,{m:('review',[]),x:('covered',['922222222'])})
        def lookup():
            return parallel_lookup({self.pid:'测试款'},ACCOUNTS,self.a,lambda:a,lambda:b)['items'][0]
        self.assertEqual(lookup()['status'],'covered')
        self.assertEqual(lookup()['repair_options'],[])
        b['items'][0]['accounts'][0]['status']='missing'
        conflict=lookup()
        self.assertEqual(conflict['status'],'review')
        self.assertTrue(conflict['action_blocked'])
        self.assertIn('911111111',next(p for p in conflict['accounts'] if p['id']==m)['plan_ids'])
        b['advertiser_id']=self.b
        kept=lookup()
        self.assertEqual(next(p for p in kept['accounts'] if p['id']==x)['status'],'review')
        self.assertFalse(kept['action_blocked'])
