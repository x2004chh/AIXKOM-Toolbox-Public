from pathlib import Path
import sys
import unittest
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_plan_relations import _collect, _lookup, _scoped_lookup, _metadata, _relations, _RelationView, current_delivery_rows


P1='3700000000000000001'
P2='3700000000000000002'
A1='samplealpha1'
A2='demo002'
PLAN='2000000000000355'


def table(headers,rows,**kwargs):
    return dict({'headers':headers,'rows':rows,'shape_ok':True,'current':True,'empty':not rows},**kwargs)


def meta(goods=1,accounts=2,plan=PLAN):
    return _metadata(f'测试计划 ID：{plan} {goods} 商品 {accounts} 抖音号 素材','已暂停')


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


class PairEvidenceTests(unittest.TestCase):
    def test_current_delivery_cells_require_explicit_handles_goods_and_plan_counts(self):
        headers=['','抖音号','操作','在投商品信息','整体消耗']
        rows=[['','示例账号甲 ID：'+A1,'编辑 删除','商品甲 ID：'+P1,'0'],
              ['','示例账号乙 ID：'+A2,'编辑 删除','商品甲 ID：'+P1,'0'],
              ['','无抖音号（仅含商城流量）','编辑 删除','-','0']]
        data=current_delivery_rows(meta(),headers,rows)
        self.assertTrue(data['relations_complete'])
        self.assertEqual([(p['product_id'],p['account']['handle']) for p in data['relations']],[(P1,A1),(P1,A2)])
        self.assertIsNone(current_delivery_rows(meta(),headers,rows[1:]))
        self.assertIsNone(current_delivery_rows(meta(),[h.replace('在投商品信息','历史商品') for h in headers],rows))
        self.assertIsNone(current_delivery_rows(meta(),headers,rows[:1]+rows[:1]))

    def test_one_product_two_accounts_exact_official_handles_and_numeric_author_id(self):
        goods=table(['商品信息','价格'],[[f'商品甲 ID：{P1}','399.00']])
        authors=table(['抖音号信息','作者ID'],[['示例账号甲 ID: '+A1,'120000012'],['示例账号乙 ID: '+A2,'120000013']])
        result=_relations(meta(),goods,authors)
        self.assertTrue(result['products_complete'] and result['accounts_complete'] and result['relations_complete'])
        self.assertEqual(result['status'],'paused')
        self.assertEqual(result['products'],[P1])
        self.assertEqual([(r['product_id'],r['account']['handle']) for r in result['relations']],[(P1,A2),(P1,A1)])
        self.assertEqual(result['accounts'][0],dict(id='120000012',handle=A1,name='示例账号甲'))
        self.assertNotIn(PLAN,result['products'])

    def test_many_to_many_only_accepts_same_row_and_bounds_exhaustiveness(self):
        goods=table(['商品信息','投放抖音号'],[[f'商品甲 ID：{P1}','示例账号乙 ID: '+A2],
                                            [f'商品乙 ID：{P2}','示例账号甲 ID: '+A1]])
        authors=table(['抖音号信息'],[['示例账号乙 ID: '+A2],['示例账号甲 ID: '+A1]])
        result=_relations(meta(2),goods,authors)
        self.assertEqual({(r['product_id'],r['account']['handle']) for r in result['relations']},{(P1,A2),(P2,A1)})
        self.assertFalse(result['relations_complete'])
        goods['headers'][1]='全部投放抖音号'
        self.assertTrue(_relations(meta(2),goods,authors)['relations_complete'])
        goods=table(['商品ID'],[[P1],[P2]])
        result=_relations(meta(2),goods,authors)
        self.assertEqual(result['relations'],[])
        self.assertFalse(result['relations_complete'])

    def test_unreadable_authors_cannot_discard_known_current_products(self):
        goods=table(['商品ID'],[[P1]])
        authors=table(['账号昵称','其他数字'],[['示例账号甲','12345678'],['示例账号乙','12345679']])
        r=_relations(meta(),goods,authors)
        self.assertTrue(r['products_complete'])
        self.assertFalse(r['accounts_complete'] or r['relations_complete'])
        self.assertEqual(r['products'],[P1])
        self.assertEqual(r['accounts'],[])

    def test_truncated_history_creation_logs_metrics_and_untyped_ids_are_not_evidence(self):
        authors=table(['抖音号信息'],[['示例账号甲 ID: '+A1],['示例账号乙 ID: '+A2]])
        for goods in [table(['商品信息'],[[f'商品 ID：{P1[:7]}...']]),
                      table(['商品信息'],[[f'商品 ID：{P1} 已移除']]),
                      table(['宣传视频ID'],[[P1]]),
                      table(['操作时间','操作类型','操作内容'],[['昨天','新建','增加商品ID: '+P1]]),
                      table(['商品ID'],[[P1]],current=False),table(['商品ID'],[[P1]],shape_ok=False)]:
            with self.subTest(goods=goods):
                r=_relations(meta(),goods,authors)
                self.assertFalse(r['relations_complete'] or r['products_complete'])
                self.assertEqual(r['relations'],[])
        r=_relations(meta(2),table(['商品ID'],[[P1]]),authors)
        self.assertFalse(r['products_complete'])
        self.assertEqual(r['relations'],[])
        r=_relations(meta(1,1),table(['商品ID'],[[P1]]),table(['抖音号信息'],[['甲 ID: '+A1],['乙 ID: '+A1]]))
        self.assertFalse(r['accounts_complete'])

    def test_financial_tab_requires_current_roster_evidence(self):
        view=_RelationView.__new__(_RelationView)
        names=['商品信息','消耗','成交ROI']
        words=[]
        view._names=lambda root,kind:{'Header':names,'DataItem':[f'商品 ID：{P1}','0','0'],'Text':words}[kind]
        view._nodes=lambda root,kind: ['t'] if kind=='Table' else []
        self.assertFalse(view._table('drawer','商品')['current'])
        words.append('当前投放商品')
        self.assertTrue(view._table('drawer','商品')['current'])

    def test_whole_store_and_empty_product_rosters_do_not_exclude_products(self):
        authors=table(['抖音号'],[[A1],[A2]])
        self.assertFalse(_relations(meta(0),table(['商品ID'],[]),authors)['products_complete'])
        self.assertFalse(_relations(dict(meta(),dynamic_products=True),table(['商品ID'],[[P1]]),authors)['products_complete'])

    def test_plan_metadata_never_recovers_prefix(self):
        self.assertIsNone(_metadata('测试 ID：186123... 2 商品','投放中'))
        self.assertIsNone(_metadata(f'编号 {PLAN} 商品', '投放中'))
        info=_metadata(f'测试计划 ID：{PLAN}','待审核')
        self.assertIsNone(info['product_count'])
        self.assertEqual(info['status'],'unknown')


class FakeView:
    def __init__(self,pages,total=None):
        self.pages=pages
        self.index=len(pages)-1
        self.total=total if total is not None else sum(map(len,pages))
        self.read=[]
    def first_page(self):
        self.index=0
    def stable_page(self,previous=None):
        return {'rows':self.pages[self.index], 'scope':'当前账户，2026-11-29 至 2026-11-29，状态筛选按页面',
                'total':self.total, 'next':self.index<len(self.pages)-1, 'prev':self.index>0}
    def details(self,row):
        self.read.append(row['plan_id'])
        return _relations(row,table(['商品ID'],[[P1]]),table(['抖音号'],[[A1],[A2]]))
    def next_page(self):
        self.index+=1


class ScanTests(unittest.TestCase):
    def test_enumerates_complete_pages_once_and_restarts_at_first(self):
        pages=[[meta(plan=str(int(PLAN)+i))] for i in range(3)]
        view=FakeView(pages)
        progress=[]
        res=_collect(view,on_progress=lambda done,total:progress.append((done,total)))
        self.assertEqual(progress,[(0,3),(1,3),(2,3),(3,3)])
        self.assertTrue(res['complete'])
        self.assertEqual(res['total'],3)
        self.assertEqual(view.read,[p[0]['plan_id'] for p in pages])
        self.assertIn('2026-11-29',res['scope'])
        self.assertEqual(_collect(view)['read_count'],3)

    def test_missing_page_duplicate_id_and_unreadable_detail_stay_distinct(self):
        self.assertFalse(_collect(FakeView([[meta()]],3))['complete'])
        self.assertFalse(_collect(FakeView([[meta()],[meta()]]))['complete'])
        view=FakeView([[meta()]])
        view.details=Mock(side_effect=ValueError('无法得到商品明细'))
        result=_collect(view)
        self.assertTrue(result['complete'])
        self.assertFalse(result['plans'][0]['relations_complete'])
        self.assertIn('无法得到商品明细',result['plans'][0]['reason'])
        self.assertTrue(result['warnings'])

    def test_switching_scope_disables_completeness(self):
        view=FakeView([[meta()],[meta(plan=str(int(PLAN)+1))]])
        original=view.stable_page
        def changed(previous=None):
            result=original(previous)
            if view.index:result['scope']='另一广告账户'
            return result
        view.stable_page=changed
        result=_collect(view)
        self.assertFalse(result['complete'])
        self.assertEqual(result['read_count'],1)

    def test_owner_is_read_from_document_context_and_every_detail_has_same_owner(self):
        owner='2000000000000676'
        p=dict(meta(),advertiser_id=owner)
        view=FakeView([[p]])
        original=view.stable_page
        view.stable_page=lambda previous=None:dict(original(previous),advertiser_id=owner,
                                                    scope_info={'date_start':'2026-11-29','date_end':'2026-11-30','plan_search':''})
        view.prepare_scope=lambda restore:[]
        snap=_scoped_lookup(view,None)
        self.assertEqual((snap['source'],snap['advertiser_id'],snap['plans'][0]['advertiser_id']),
                         ('workbench_current_plans',owner,owner))
        self.assertTrue(snap['scope_verified'])
        self.assertGreater(snap['captured_at'],0)
        original_details=view.details
        view.details=lambda p:dict(original_details(p),advertiser_id='1860000000000111')
        self.assertFalse(_collect(view)['complete'])

    def test_different_owners_in_multi_product_filtered_lookup_are_not_merged(self):
        view=FakeView([[]])
        view.product_filter=lambda:{'ok':True}
        view.set_product_filter=lambda c,p:setattr(view,'pid',p)
        view.restore_filter=lambda c:None
        view.applied_product=lambda pid:True
        original=view.stable_page
        view.stable_page=lambda previous=None:dict(original(previous),advertiser_id=PLAN if view.pid==P1 else str(int(PLAN)+1))
        snap=_lookup(view,[P1,P2])
        self.assertFalse(snap['complete'])
        self.assertFalse(snap['advertiser_id'] or snap['plans'])

    def test_consecutive_unreadable_stops_before_remaining_plans(self):
        rows=[meta(plan=str(int(PLAN)+i)) for i in range(6)]
        view=FakeView([rows])
        view.details=Mock(side_effect=ValueError('当前明细未识别'))
        result=_collect(view)
        self.assertFalse(result['complete'])
        self.assertEqual((result['read_count'],result['total']),(3,6))
        self.assertIn('3/6',result['warnings'][0])

    def test_only_attested_product_filter_can_return_absence_and_is_restored(self):
        view=FakeView([[]])
        view.product_filter=Mock(return_value={'kind':'product'})
        view.set_product_filter=Mock()
        view.restore_filter=Mock()
        view.applied_product=Mock(return_value=True)
        r=_lookup(view,[P1,P2])
        self.assertEqual((r['lookup'],r['filter_product_ids']),('product_filter',[P1,P2]))
        self.assertTrue(r['complete'])
        view.restore_filter.assert_called_once()
        view.applied_product.return_value=False
        r=_lookup(view,[P1])
        self.assertEqual(r['lookup'],'plan_index')
        self.assertNotIn('filter_product_ids',r)

    def test_all_shop_uses_one_index_and_never_calls_plan_search_with_product_id(self):
        view=FakeView([[meta()]])
        view.product_filter=Mock(side_effect=AssertionError('large requests should index once'))
        view._search=Mock(side_effect=AssertionError('plan search never receives a product id'))
        ids=[str(int(P1)+i) for i in range(159)]
        self.assertEqual(_lookup(view,ids)['lookup'],'plan_index')
        self.assertEqual(view.read,[PLAN])
        native=_RelationView.__new__(_RelationView)
        f=Mock(CurrentName='输入计划名称/ID后回车搜索',CurrentIsEnabled=True,CurrentIsOffscreen=False)
        native._nodes=lambda root,kind:[f]
        native.doc='doc'
        self.assertFalse(native._filter_field())

    def test_restricted_or_not_restored_search_prevents_negative_conclusions(self):
        view=FakeView([[meta()]])
        restored=[]
        def prepare(undo):
            undo.append(lambda:restored.append('原名称搜索') is None)
            return ['原有商品筛选无法可靠清除并恢复。']
        view.prepare_scope=prepare
        result=_scoped_lookup(view,None)
        self.assertEqual(restored,['原名称搜索'])
        self.assertFalse(result['complete'])
        self.assertEqual(len(result['plans']),1)
        self.assertIn('筛选',result['warnings'][0])
        def failed(undo):
            undo.append(lambda:False)
            return []
        view.prepare_scope=failed
        self.assertFalse(_scoped_lookup(view,None)['complete'])


if __name__=='__main__':
    unittest.main()
