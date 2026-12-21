import csv
import copy
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_account_lookup import accounts, compare, inputs, plan_action, read_export, revalidate_repair, scope_export


X,M='samplealpha1','demo002'
A,B,C=('2000000000000004401','2000000000000004502','3890000000000000003')
P,Q='5010000000000001','5010000000000002'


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


class ExistingPlanTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path=Path(temp.name)/'计划明细.csv'
        self.products,self.picks=inputs({'product_ids':[A,B,C],'account_ids':[X,M]})

    def export(self,rows,columns=None):
        with self.path.open('w',newline='',encoding='utf-8-sig') as out:
            stream=csv.writer(out)
            stream.writerow(columns or ['商品 ID','计划 ID','抖音号','计划状态'])
            stream.writerows(rows)
        return read_export(self.path)

    def test_paused_counts_mixed_and_no_plan(self):
        source=self.export([[A,P,'@samplealpha1','已暂停'],[B,Q,X,'投放中'],[B,Q,M,'投放中']])
        item=compare(self.products,self.picks,source)['items']
        self.assertEqual([r['status'] for r in item],['partial','covered','missing'])
        self.assertEqual(item[0]['accounts'][0]['plan_ids'],[P])
        self.assertEqual(item[0]['accounts'][1]['status'],'missing')
        men=compare(self.products,[accounts()[1]],source)['items']
        self.assertEqual([r['status'] for r in men],['missing','covered','missing'])

    def test_listed_product_without_actor_details_remains_visible_on_throttling(self):
        source={'source':'authorized_plans','complete':True,'rate_limited':True,'plans':[
            {'plan_id':P,'products':[A],'products_complete':False,'lookup_product_ids':[A,B],'status':'paused'}]}
        a,b,c=compare(self.products,self.picks,source)['items']
        self.assertEqual(a['status'],'review')
        self.assertEqual(a['product_plans'],{'status':'listed','plan_ids':[P]})
        self.assertEqual(b['product_plans']['status'],'review')
        self.assertEqual(c['product_plans']['status'],'none')
        source.update(complete=False)
        self.assertEqual(compare(self.products,self.picks,source)['items'][2]['product_plans']['status'],'review')

    def test_unread_page_unknown_association_and_unrelated_product(self):
        source=self.export([[A,P,'','投放中'],[B,Q,M,'投放中']])
        item=compare(self.products,self.picks,source)['items']
        self.assertEqual([r['status'] for r in item],['review','partial','missing'])
        source['complete']=False
        item=compare(self.products,self.picks,source)['items']
        self.assertEqual([r['status'] for r in item],['review','review','review'])
        self.assertEqual(item[1]['accounts'][1]['status'],'covered')

    def test_multi_product_multi_account_is_not_a_cross_join(self):
        source=self.export([['、'.join([A,B]),P,','.join([X,M]),'投放中']])
        items=compare(self.products,self.picks,source)['items']
        self.assertEqual([r['status'] for r in items],['review','review','missing'])
        source=self.export([[A,P,X,'投放中'],[B,P,M,'投放中']])
        items=compare(self.products,self.picks,source)['items']
        self.assertEqual([[a['status'] for a in r['accounts']] for r in items],
                         [['covered','missing'],['missing','covered'],['missing','missing']])

    def test_names_are_normalized_but_explicit_handle_wins_and_duplicates_require_review(self):
        source=self.export([[A,P,'示例账号甲','已开启']])
        item=compare(self.products,self.picks,source)['items'][0]
        self.assertEqual([a['status'] for a in item['accounts']],['covered','missing'])
        source=self.export([[A,P,'','示例账号甲'],[B,Q,'other_handle','示例账号甲']],
                           ['商品ID','计划ID','抖音号','抖音号昵称'])
        items=compare(self.products,self.picks,source)['items']
        self.assertEqual(items[0]['accounts'][0]['status'],'review')
        self.assertEqual(items[1]['accounts'][0]['status'],'missing')

    def test_missing_plan_id_and_missing_product_do_not_become_absence(self):
        source=self.export([[A,'',X,'已开启'],['',P,M,'已暂停']])
        items=compare(self.products,self.picks,source)['items']
        self.assertEqual(items[0]['accounts'][0]['status'],'review')
        self.assertEqual(items[1]['accounts'][1]['status'],'review')
        self.assertEqual(items[1]['accounts'][0]['status'],'missing')

    def test_deleted_and_ended_plans_do_not_authorize_recreating_ended_pair(self):
        source=self.export([[A,P,X,'已删除'],[B,Q,M,'已结束']])
        items=compare(self.products,self.picks,source)['items']
        self.assertEqual(items[0]['status'],'missing')
        self.assertEqual(items[1]['accounts'][1]['status'],'review')

    def test_no_author_header_no_search_by_title_or_scientific_id(self):
        with self.assertRaises(ValueError):
            self.export([[A,P,'示例账号甲']],['商品 ID','计划 ID','计划名称'])
        with self.assertRaises(ValueError):
            self.export([['3.891E18',P,X,'已开启']])
        for payload in ({'product_ids':[A],'account_ids':[]},{'product_ids':[float(A)],'account_ids':[M]}):
            with self.assertRaises(ValueError):
                inputs(payload)

    def test_export_scopes_split_only_when_product_has_multiple_explicit_owners(self):
        first,second='2000000000000456','2000000000000599'
        raw=self.export([[A,P,X,first],[A,Q,M,second],[B,P,X,first],[C,Q,M,second]],
                        ['商品ID','计划ID','抖音号','广告账户ID'])
        result=compare(self.products,self.picks,raw)
        self.assertEqual([r['status'] for r in result['items']],['review','partial','partial'])
        self.assertEqual([a['plan_ids'] for a in result['items'][0]['accounts']],[[],[]])
        self.assertEqual(result['advertiser_id'],'')
        self.assertIn(first+'、'+second,' '.join(result['warnings']))
        legacy=self.export([[A,P,X],[A,Q,M]],['商品ID','计划ID','抖音号'])
        covered=compare(self.products,self.picks,legacy)['items'][0]
        self.assertEqual(covered['status'],'covered')
        self.assertEqual([a['plan_ids'] for a in covered['accounts']],[[P],[Q]])
        self.assertFalse(covered['repair_options'])

    def test_active_advertiser_scopes_imported_plan_evidence(self):
        snapshot = self.export([[A,P,X,'810001'],[A,Q,M,'810002']],
                               ['商品ID','计划ID','抖音号','广告账户ID'])
        own = scope_export(snapshot, '810001')
        self.assertEqual([row['plan_id'] for row in own['plans']], [P])
        with self.assertRaisesRegex(ValueError, '其他投放账户'):
            scope_export(snapshot, '810003')
        anonymous = self.export([[A,P,X,'已暂停']])
        self.assertFalse(scope_export(anonymous, '810001')['complete'])

    def test_desktop_scan_reads_existing_plans_only(self):
        from desktop import AppApi
        with tempfile.TemporaryDirectory() as temp:
            api=AppApi(data_root=Path(temp))
            self.assertEqual([a['id'] for a in api.qianchuan_workbench_lookup('accounts',{})['data']['accounts']],[X,M])
            source=self.export([[A,P,X,'已暂停']])
            with patch.object(api._dedicated_reader,'plan_relations',return_value=source) as reader, \
                    patch('qianchuan_workbench_form.prepare_draft') as create, patch.object(api,'_workbench_access'), \
                    patch('desktop.notify_task') as notice:
                result=api.qianchuan_workbench_lookup('scan',{'product_ids':[A],'account_ids':[X]})
            self.assertEqual(result['data']['items'][0]['status'],'covered')
            reader.assert_called_once_with([accounts()[0]],product_ids=[A],expected_account_id=None)
            create.assert_not_called()
            notice.assert_called_once()


class RepairTests(unittest.TestCase):
    owner='2000000000000456'
    now=1888888888

    def plan(self,pid=A,author=X,plan_id=P,**changes):
        names={a['id']:a['official_name'] for a in accounts()}
        actor={'handle':author,'name':names[author],'id':'12345678'}
        return dict({'plan_id':plan_id,'advertiser_id':self.owner,'products':[pid],'accounts':[actor],
                     'relations':[{'product_id':pid,'account':dict(actor)}],'products_complete':True,
                     'accounts_complete':True,'relations_complete':True,'status':'paused'},**changes)

    def snap(self,plans=None,**changes):
        plans=[self.plan()] if plans is None else plans
        return dict({'source':'workbench_current_plans','advertiser_id':self.owner,'complete':True,
                     'captured_at':self.now,'scope_verified':True,'lookup':'plan_index',
                     'total':len(plans),'read_count':len(plans),'plans':plans},**changes)

    def item(self,s,picks=(X,M)):
        products,selected=inputs({'product_ids':[A],'account_ids':list(picks)})
        return compare(products,selected,s)['items'][0]

    def test_missing_member_only_and_source_outside_selected_scope(self):
        for source,target in ((X,M),(M,X)):
            snap=self.snap([self.plan(author=source)])
            for picks in ((target,),(source,target)):
                row=self.item(snap,picks)
                self.assertEqual(len(row['accounts']),len(picks))
                [option]=row['repair_options']
                self.assertEqual((option['plan_id'],option['advertiser_id'],option['source_account_id'],option['target_account_id']),
                                 (P,self.owner,source,target))
                self.assertEqual(set(option),{'plan_id','advertiser_id','source_account_id','source_name','target_account_id','target_name'})
            self.assertFalse(self.item(snap,(source,))['repair_options'])
        self.assertFalse(self.item(self.snap([]))['repair_options'])

    def test_targets_with_an_existing_pair_any_plan_do_not_get_a_repair(self):
        snap=self.snap([self.plan(),self.plan(author=M,plan_id=Q,status='active')])
        self.assertEqual(self.item(snap)['status'],'covered')
        self.assertFalse(self.item(snap)['repair_options'])

    def test_route_by_two_store_handles_even_with_unrelated_current_plans(self):
        third={'handle':'other','name':'其他号'}
        unrelated=self.plan(accounts=[third],relations=[{'product_id':A,'account':third}])
        self.assertEqual(plan_action(self.item(self.snap([unrelated]))),'new')
        self.assertEqual(plan_action(self.item(self.snap([]))),'new')
        self.assertEqual(plan_action(self.item(self.snap([unrelated],complete=False))),'review')
        for source,target in ((X,M),(M,X)):
            partial=self.snap([self.plan(author=source)])
            self.assertEqual(plan_action(self.item(partial)),'repair')
            self.assertEqual(plan_action(self.item(partial,(target,))),'repair')
            self.assertEqual(plan_action(self.item(partial,(source,))),'skip')
        split=self.item(self.snap([self.plan(author=X),self.plan(author=M,plan_id=Q)]))
        self.assertEqual(plan_action(split),'skip')
        self.assertEqual(plan_action({**split,'action_blocked':True}),'review')

    def test_split_coverage_gathers_all_current_plans_once_per_selected_handle(self):
        third='5010000000000003'
        rows=[self.plan(author=M,plan_id=Q,status='active'),self.plan(plan_id=third,status='current'),
              self.plan(),self.plan(pid=B,author=M,plan_id='5010000000000004')]
        for ordering in (rows,rows[::-1]):
            result=compare({A:'同款',B:'其他商品'},accounts(),self.snap(ordering))
            self.assertEqual(result['advertiser_id'],self.owner)
            item=result['items'][0]
            self.assertEqual(item['status'],'covered')
            self.assertEqual([a['plan_ids'] for a in item['accounts']],[[P,third],[Q]])
            self.assertFalse(item['repair_options'])
            self.assertFalse(any(a['status']=='missing' for a in item['coverage_accounts']))
            self.assertEqual(result['items'][1]['status'],'partial')
            single=self.item(self.snap(ordering),(M,))
            self.assertEqual([a['id'] for a in single['accounts']],[M])
            self.assertEqual(single['coverage_accounts'],item['coverage_accounts'])
            self.assertFalse(single['repair_options'])

    def test_target_in_another_plan_invalidates_old_repair_with_covering_plan_id(self):
        original=self.item(self.snap(),(M,))['repair_options'][0]
        next_scan=self.snap([self.plan(),self.plan(author=M,plan_id=Q)])
        with self.assertRaisesRegex(ValueError,Q):
            revalidate_repair(next_scan,A,[M],original,now=self.now)
        for invalid in (self.plan(author=M,plan_id=Q,status='unknown'),
                        self.plan(author=M,plan_id=Q,status='ended'),
                        self.plan(author=M,plan_id=Q,advertiser_id='2000000000000599')):
            item=self.item(self.snap([self.plan(),invalid]))
            self.assertEqual([a['status'] for a in item['accounts']],['covered','review'])
            self.assertFalse(item['repair_options'])
        partial=self.item(self.snap([self.plan()],complete=False))
        self.assertEqual([a['status'] for a in partial['accounts']],['covered','review'])
        self.assertFalse(partial['repair_options'])

    def test_incomplete_and_ambiguous_scopes_rows_and_sources_cannot_offer_edit(self):
        for key,value in [('scope_verified',False),('advertiser_id',''),('read_count',0),('total',3),
                          ('source','plan_export'),('captured_at',None),('complete',False)]:
            with self.subTest(key=key):
                self.assertFalse(self.item(self.snap(**{key:value}))['repair_options'])
        for changes in ({'advertiser_id':'1860000000000000'},{'status':'deleted'},{'status':'ended'},
                        {'status':'historical'},{'status':'unknown'},{'relations_complete':False},
                        {'products_complete':False},{'accounts_complete':False},{'dynamic_products':True},
                        {'products':[A,B]},{'plan_id':''}):
            self.assertFalse(self.item(self.snap([self.plan(**changes)]))['repair_options'],changes)
        self.assertFalse(self.item(self.snap([self.plan(),self.plan()]))['repair_options'])
        self.assertFalse(self.item(self.snap([self.plan(),self.plan(plan_id=Q,status='ended')]))['repair_options'])
        row=self.item(self.snap(lookup='product_filter',filter_product_ids=[B]))
        self.assertFalse(row['repair_options'])
        self.assertEqual(row['accounts'][1]['status'],'review')
        partial=self.snap([self.plan(),self.plan(pid=B,plan_id=Q,advertiser_id='1860000000000088')])
        self.assertFalse(self.item(partial)['repair_options'])
        self.assertEqual(self.item(partial)['accounts'][1]['status'],'review')

    def test_handle_and_per_product_roster_must_agree(self):
        for mutate in [
                lambda p:p['accounts'][0].update(name='示例账号乙'),
                lambda p:p['relations'][0]['account'].pop('handle'),
                lambda p:p['accounts'].append({'handle':M,'name':'示例账号乙'}),
                lambda p:p['relations'].append({'product_id':B,'account':p['accounts'][0]})]:
            plan=self.plan()
            mutate(plan)
            self.assertFalse(self.item(self.snap([plan]))['repair_options'])

    def test_prepare_rechecks_age_scope_expected_candidate_and_each_account(self):
        snap=self.snap()
        original=self.item(snap,(M,))['repair_options'][0]
        self.assertEqual(revalidate_repair(snap,A,[M],original,now=self.now,not_before=self.now),original)
        for reread,pid,picks,opt,elapsed in [
                (snap,A,[X],original,0),(snap,A,[M],original,121),
                (snap,B,[M],original,0),(snap,A,[M],dict(original,plan_id=Q),0),
                (snap,A,[M],dict(original,target_name='其他账号'),0),
                (self.snap([self.plan(),self.plan(author=M,plan_id=Q)]),A,[M],original,0)]:
            with self.assertRaises(ValueError):
                revalidate_repair(reread,pid,picks,opt,now=self.now+elapsed)
        with self.assertRaises(ValueError):
            revalidate_repair(snap,A,[M],original,now=self.now,not_before=self.now+1)
        foreign=copy.deepcopy(snap)
        foreign['advertiser_id']=foreign['plans'][0]['advertiser_id']='2000000000000799'
        with self.assertRaises(ValueError):
            revalidate_repair(foreign,A,[M],original,now=self.now)

    def test_export_can_explain_next_step_but_never_offers_edit(self):
        result=self.item(self.snap(source='plan_export'),(M,))
        self.assertFalse(result['repair_options'])
        self.assertIn('登录态',result['repair_hint'])
