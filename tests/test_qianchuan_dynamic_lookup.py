"""Arbitrary registered handles retain the same exact-product and receipt rules."""
import copy
import sys
import tempfile
import time
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_account_lookup import (
    accounts, authorized_lookup, compare, inputs, plan_action, revalidate_repair,
)
from qianchuan_account_registry import save_accounts
from qianchuan_lookup_sources import parallel_lookup
from qianchuan_plan_repair import ExistingPlanRepairs
from qianchuan_service import QianchuanService
import test_qianchuan_plan_repair as repair_fixture


OWNER='2000000000000456'
PRODUCT='2000000000000004401'
PLAN='5010000000000001'
THIRD={'id':'Brand.New_03','name':'新增三号','official_name':'','verified_name':False}
FOURTH={'id':'brand04','name':'新增四号','official_name':'','verified_name':False}


def plan(actor, plan_id=PLAN):
    return dict(plan_id=plan_id,advertiser_id=OWNER,status='paused',products=[PRODUCT],
                products_complete=True,accounts=[actor],accounts_complete=True,
                relations=[{'product_id':PRODUCT,'account':dict(actor)}],relations_complete=True)


def snapshot(plans,**changes):
    return dict(source='workbench_current_plans',advertiser_id=OWNER,complete=True,
                captured_at=time.time(),scope_verified=True,lookup='plan_index',
                total=len(plans),read_count=len(plans),plans=plans,**changes)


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


class DynamicLookupTests(unittest.TestCase):
    def setUp(self):
        self.roster=[*accounts(),dict(THIRD),dict(FOURTH)]

    def result(self,plans,selected=None,**changes):
        return compare({PRODUCT:'商品'},selected or [THIRD,FOURTH],snapshot(plans,**changes),
                       universe=self.roster)['items'][0]

    def test_input_uses_saved_scope_and_does_not_revert_an_empty_list(self):
        products,picks=inputs({'product_ids':[PRODUCT],'account_ids':['brand.new_03']},universe=self.roster)
        self.assertEqual(list(products),[PRODUCT])
        self.assertEqual(picks,[THIRD])
        for roster in ([],accounts()):
            with self.assertRaises(ValueError):
                inputs({'product_ids':[PRODUCT],'account_ids':[THIRD['id']]},universe=roster)
        self.assertEqual(accounts([]),[])
        with self.assertRaises(ValueError):
            compare({PRODUCT:'商品'},[THIRD],snapshot([]))

    def test_third_and_fourth_handles_covered_in_different_plans_need_no_repair(self):
        row=self.result([plan({'handle':THIRD['id'].lower()}),
                         plan({'handle':FOURTH['id']},'5010000000000002')])
        self.assertEqual(row['status'],'covered')
        self.assertEqual([a['id'] for a in row['accounts']],[THIRD['id'],FOURTH['id']])
        self.assertEqual([a['plan_ids'] for a in row['accounts']],[[PLAN],['5010000000000002']])
        self.assertEqual(row['coverage_account_ids'],[a['id'] for a in self.roster])
        self.assertEqual(plan_action(row),'skip')
        self.assertFalse(row['repair_options'])

    def test_custom_display_name_never_proves_account_identity(self):
        spoof={**THIRD,'name':'示例账号甲','official_name':'示例账号甲','verified_name':False}
        for actor in ({'name':'示例账号甲'},{'name':THIRD['name']}):
            row=compare({PRODUCT:'商品'},[spoof],snapshot([plan(actor)]),universe=[*accounts(),spoof])['items'][0]
            self.assertEqual(row['accounts'][0]['status'],'review')
            self.assertFalse(row['repair_options'])
        row=compare({PRODUCT:'商品'},[spoof],snapshot([plan({'handle':'unrelated','name':spoof['name']})]),
                    universe=[*accounts(),spoof])['items'][0]
        self.assertEqual(row['accounts'][0]['status'],'missing')

    def test_numeric_platform_uid_does_not_impersonate_numeric_public_handle(self):
        numeric={'id':'123456789','name':'数字抖音号','official_name':'','verified_name':False}
        for actor,expected in (({'id':numeric['id']},'review'),({'handle':numeric['id']},'covered')):
            row=compare({PRODUCT:'商品'},[numeric],snapshot([plan(actor)]),universe=[numeric])['items'][0]
            self.assertEqual(row['status'],expected)

    def test_missing_fourth_can_join_exact_third_plan_without_assuming_two_defaults(self):
        raw=snapshot([plan({'handle':THIRD['id'].lower(),'name':'当前官方昵称'})])
        row=compare({PRODUCT:'商品'},[FOURTH],raw,universe=self.roster)['items'][0]
        self.assertEqual(plan_action(row),'repair')
        self.assertEqual(len(row['repair_options']),1)
        option=row['repair_options'][0]
        self.assertEqual((option['source_account_id'],option['target_account_id']),(THIRD['id'],FOURTH['id']))
        self.assertEqual(revalidate_repair(raw,PRODUCT,[FOURTH['id']],option,universe=self.roster),option)

    def test_removed_or_unread_scope_cannot_be_assumed_missing(self):
        unrelated=plan({'handle':'outside_scope'})
        row=self.result([unrelated])
        self.assertEqual(plan_action(row),'new')
        row['coverage_accounts'][2].update(status='review')
        row['accounts'][0].update(status='review')
        self.assertEqual(plan_action(row),'review')
        fresh=self.result([unrelated])
        fresh.pop('coverage_account_ids')
        self.assertEqual(plan_action(fresh),'review')
        # Explicit independent plans still use the complete selected-group evidence.
        self.assertEqual(plan_action(fresh,separate_group=True),'new')

    def test_custom_only_scope_can_create_without_the_old_two_accounts(self):
        raw=snapshot([plan({'handle':'unrelated_handle'})])
        row=compare({PRODUCT:'商品'},[THIRD],raw,universe=[THIRD])['items'][0]
        self.assertEqual([a['id'] for a in row['coverage_accounts']],[THIRD['id']])
        self.assertEqual(plan_action(row),'new')

    def test_api_lookup_threads_custom_scope_without_losing_selected_handle(self):
        uid='311223344'
        batch=dict(complete=True,history_complete=True,index_complete=True,items=[dict(
            id=PLAN,status='DISABLE',opt_status='DISABLE',products=[PRODUCT],accounts=[uid],
            detail_complete=True,coverage=[dict(product_id=PRODUCT,account_id=uid)],
            account_profiles={uid:{'id':uid,'handle':THIRD['id'].lower(),'name':'官方三号'}})])
        result=authorized_lookup(SimpleNamespace(advertiser_id=OWNER),
                                 dict(product_ids=[PRODUCT],account_ids=[THIRD['id']]),
                                 batch=batch,universe=self.roster)
        self.assertEqual(result['items'][0]['status'],'covered')
        self.assertEqual(result['items'][0]['accounts'][0]['id'],THIRD['id'])

    def test_parallel_sources_keep_new_accounts_unknowns_and_conflicts(self):
        def source(member):
            return dict(advertiser_id=OWNER,complete=True,items=[dict(id=PRODUCT,accounts=[member],repair_options=[])])
        api=source(dict(id=THIRD['id'].lower(),status='covered',plan_ids=[PLAN]))
        web=source(dict(id=THIRD['id'],status='review',plan_ids=[]))
        def run():
            return parallel_lookup({PRODUCT:'商品'},[THIRD],OWNER,lambda:api,lambda:web,
                                   universe=self.roster)['items'][0]
        self.assertEqual(run()['status'],'covered')
        web['items'][0]['accounts'][0]['status']='missing'
        self.assertTrue(run()['action_blocked'])
        api['items'][0]['accounts']=[]
        web['items'][0]['accounts']=[]
        unknown=run()
        self.assertEqual(unknown['status'],'review')
        self.assertEqual([a['id'] for a in unknown['accounts']],[THIRD['id']])


class DynamicRepairTests(unittest.TestCase):
    def setUp(self):
        temporary=tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.database=QianchuanService(Path(temporary.name)).database
        self.platform=repair_fixture.Platform('third_handle','fourth_handle')
        self.roster=[*accounts(),{'id':'third_handle','name':'第三号'},{'id':'fourth_handle','name':'第四号'}]
        save_accounts(self.database,repair_fixture.ADVERTISER,self.roster)

    def service(self):
        p=self.platform
        return ExistingPlanRepairs(self.database,p.read,p.context,p.session.inspect_saved)

    def test_third_to_fourth_repair_keeps_original_plan_settings_and_id(self):
        p=self.platform
        before=copy.deepcopy(p.saved)
        service=self.service()
        prepared=service.prepare(p.req)
        self.assertEqual(prepared['status'],'prepared')
        self.assertEqual(p.saves,0)
        self.assertEqual(service.confirm(prepared['ticket_id'])['status'],'updated')
        self.assertEqual(p.saved['settings'],before['settings'])
        self.assertEqual(p.saved['products'][repair_fixture.PRODUCT]['third_handle'],
                         before['products'][repair_fixture.PRODUCT]['third_handle'])
        self.assertEqual(p.saves,1)

    def test_removal_keeps_unknown_receipt_and_never_resends(self):
        p=self.platform
        service=self.service()
        prepared=service.prepare(p.req)
        p.timed_out=True
        self.assertEqual(service.confirm(prepared['ticket_id'])['status'],'unknown')
        save_accounts(self.database,repair_fixture.ADVERTISER,[])
        restored=self.service()
        self.assertEqual(restored.prepare(p.req)['ticket_id'],prepared['ticket_id'])
        self.assertEqual(restored.confirm(prepared['ticket_id'])['status'],'unknown')
        self.assertEqual(restored.reconcile(prepared['ticket_id'])['status'],'updated')
        self.assertEqual(p.saves,1)
        with self.assertRaises(ValueError):
            restored.prepare(p.req)

    def test_existing_preview_identity_survives_list_removal_but_new_prepare_does_not(self):
        service=self.service()
        prepared=service.prepare(self.platform.req)
        save_accounts(self.database,repair_fixture.ADVERTISER,[])
        with self.assertRaises(ValueError):
            self.service().prepare(self.platform.req)
        self.assertEqual(self.service().confirm(prepared['ticket_id'])['status'],'updated')
        self.assertEqual(self.platform.saves,1)

