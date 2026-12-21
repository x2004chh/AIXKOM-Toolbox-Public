import tempfile
import unittest
from pathlib import Path

from test_qianchuan_service import Platform, QianchuanService, page


class ApiGroups(unittest.TestCase):
    pid='2000000000000002686'
    handles=['samplealpha1','demo002']
    ids=['21','22']

    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.platform=p=Platform('123456')
        self.service=QianchuanService(Path(tmp.name),lambda token,aid:p,lambda client:client)
        self.service.dispatch('connect',{'advertiser_id':p.advertiser_id,'token':'fixture'})
        p.catalog_rows=[{'id':self.pid,'name':'测试商品'}]
        self.roster=[dict(id=a,name=h,show_id=h,eligible=True,authorized=True,limited=False,occupied=False,mall=True)
                     for a,h in zip(self.ids,self.handles)]
        p.accounts=lambda pid:page(self.roster)
        self.reads=[]
        def plans(**query):
            self.reads.append(query)
            return dict(page(list(p.plans_by_id.values())),history_complete=True)
        p.plans=plans
        p.videos=lambda pid,aid:page([] if aid=='21' else [{'id':'601000001'},{'id':'601000002'}])
        self.sent=[]
        def submit(pid,actors,videos,settings,name):
            ident='509000000000000'+str(len(self.sent)+1)
            self.sent.append((actors,videos,settings,name))
            p.plans_by_id[ident]=self.existing(ident,actors,name)
            return ident
        p.create=submit

    def existing(self,ident,actors,name):
        return dict(id=ident,name=name,products=[self.pid],accounts=actors,status='ENABLE',detail_complete=True,
                    coverage=[dict(product_id=self.pid,account_id=aid,mall=True) for aid in actors])

    def preview(self,**args):
        payload=dict(product_ids=[self.pid],account_ids=self.ids,independent_account_ids=self.ids,
                     budget=300,roi=7.99,include_videos=True,pause_when_empty=True,
                     naming=dict(products=[dict(id=self.pid,product_code='8175')],naming_date='2026-12-01'))
        return self.service.dispatch('preview',dict(payload,**args))

    def publish(self,preview):
        return self.service.dispatch('publish',{'preview_id':preview['preview_id']})['rows']

    def test_each_group_has_own_materials_name_budget_guard_and_receipt(self):
        preview=self.preview()
        self.assertEqual(len(self.reads),1)
        self.assertEqual((preview['daily_total'],preview['created_daily_total']),(300,600))
        self.assertEqual([r['plan_name'] for r in preview['rows']],['8175 26.12.01 @'+h for h in self.handles])
        self.assertEqual(self.sent,[])
        receipts=self.publish(preview)
        self.assertEqual([r['status'] for r in receipts],['paused','created'])
        self.assertEqual(len({r['plan_id'] for r in receipts}),2)
        self.assertEqual([set(r[1]) for r in self.sent],[{'21'},{'22'}])
        self.assertEqual([r[2]['budget'] for r in self.sent],[300,300])
        self.assertTrue(all(r['lookup_products']==[self.pid] for r in self.reads))
        self.assertEqual(sum(q.get('single_product_only',False) for q in self.reads),2)
        self.assertEqual(len(self.reads),3)
        self.assertEqual([r['action'] for r in self.preview()['rows']],['skip','skip'])
        with self.service.database() as db:
            self.assertEqual([r['stage'] for r in db.execute('SELECT * FROM qc_api_plan_groups ORDER BY actors')],['paused','created'])

    def test_partial_coverage_and_one_chosen_independent_never_borrows_the_covered_account(self):
        old='5100000000000001'
        self.platform.plans_by_id[old]=self.existing(old,['21'],'已建')
        preview=self.preview(independent_account_ids=['22'])
        self.assertEqual([(r['group_kind'],r['accounts'],r['action']) for r in preview['rows']],
                         [('shared',['21'],'skip'),('independent',['22'],'active')])
        preview=self.preview(independent_account_ids=['22'],product_target_accounts={self.pid:['22']})
        self.assertEqual((len(preview['rows']),preview['created_daily_total']),(1,300))
        self.roster[1]['occupied']=True
        self.assertEqual(self.publish(preview)[0]['status'],'skipped')
        self.assertEqual(self.sent,[])

    def test_unconfirmed_first_group_holds_all_groups_of_the_same_product(self):
        create=self.platform.create
        def uncertain(pid,actors,*args):
            if actors==['21']:
                raise RuntimeError('回执中断')
            return create(pid,actors,*args)
        self.platform.create=uncertain
        result=self.publish(self.preview())
        self.assertEqual([r['status'] for r in result],['unknown','skipped'])
        self.assertIn('同商品',result[1]['message'])
        self.assertEqual([r['action'] for r in self.preview()['rows']],['skip','skip'])
        self.assertEqual(self.sent,[])

    def test_turning_off_independent_keeps_the_imported_product_targets(self):
        preview=self.preview(independent_account_ids=[],product_target_accounts={self.pid:['22']},lookup_handles=self.handles)
        self.assertEqual([(r['group_kind'],r['accounts']) for r in preview['rows']],[('shared',['22'])])
        old='5100000000000001'
        self.platform.plans_by_id[old]=dict(self.existing(old,['21'],'已建'),account_profiles={'21':{'handle':self.handles[0]}})
        [row]=self.publish(preview)
        self.assertEqual(row['status'],'skipped')
        self.assertIn('补号',row['message'])
        self.assertEqual(self.sent,[])

    def test_ambiguous_handle_stays_blocked_if_only_one_of_the_uids_is_eligible(self):
        self.roster.append(dict(self.roster[0],id='29',eligible=False))
        rows=self.preview(lookup_handles=self.handles)['rows']
        self.assertEqual([r['action'] for r in rows],['skip','active'])
        self.assertIn('唯一对应',rows[0]['reason'])

    def test_shared_rate_limit_stops_the_remaining_queries(self):
        preview=self.preview()
        reads=[]
        def limited(**query):
            reads.append(query)
            return dict(page([]),complete=False,rate_limited=True)
        self.platform.plans=limited
        receipts=self.publish(preview)
        self.assertEqual(len(reads),1)
        self.assertEqual(self.sent,[])
        self.assertTrue(all('限流' in r['message'] for r in receipts))
