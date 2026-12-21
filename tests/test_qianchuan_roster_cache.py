"""Exercise the public job and saved-batch entry points against an isolated SQLite database."""
import contextlib
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_roster_cache import EVIDENCE_TTL
from qianchuan_service import QianchuanService
from qianchuan_webview2 import SessionError


OWNER,OTHER='1800000000000001','1800000000000002'
A,B,C='3700000000000000001','3700000000000000002','3700000000000000003'
X,Y,Z='seller_a','seller_b','seller_c'


def roster(pid,owner):
    return {'product_id':pid,'account_id':owner,'accounts_complete':True,
            'accounts':[{'id':h,'eligible':True,'mall':h==X} for h in (X,Y,Z)]}


class SavedRosterTests(unittest.TestCase):
    def setUp(self):
        temp=tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.database=QianchuanService(Path(temp.name)).database
        self.time=1780000000
        self.done=threading.Event()
        self.web=Mock(side_effect=roster)
        self.access=Mock(side_effect=contextlib.nullcontext)

    def jobs(self,**options):
        return BatchAccountJobs(self.access,lambda *_:self.done.set(),self.web,database=self.database,
                                clock=lambda:self.time,**options)

    def request(self,products,handles=(X,Y),owner=OWNER,**options):
        return dict(product_ids=list(products),account_ids=list(handles),advertiser_id=owner,**options)

    def run_job(self,jobs,request):
        self.done.clear()
        jobs.action('start',request)
        self.assertTrue(self.done.wait(3))
        return jobs.action('status')

    def test_restart_reorder_subset_and_incremental_read_use_persistent_results(self):
        initial=self.run_job(self.jobs(),self.request([A,B]))
        self.assertEqual(initial['read_count'],2)
        jobs=self.jobs()
        projected=jobs.action('cached',self.request([B,A,C],handles=[Y,X]))
        self.assertEqual([r['status'] for r in projected['rows']],['complete','complete','pending'])
        self.assertEqual((projected['cached_count'],projected['remaining_count'],projected['read_count']),(2,1,0))
        snap=self.run_job(jobs,self.request([B,A,C],handles=[Y,X]))
        self.assertEqual((snap['cached_count'],snap['read_count']),(2,1))
        self.assertEqual([c.args[0] for c in self.web.call_args_list],[A,B,C])
        row=jobs.read_for_batch(OWNER,[B],[Y])[B]
        self.assertTrue(row['selection_ready'])
        self.assertEqual(row['cache_source'],'local')
        self.assertEqual(self.web.call_count,3)
        self.assertEqual(jobs.action('cached',self.request([B],handles=[Z]))['remaining_count'],1)
        self.assertEqual(jobs.action('cached',self.request([B],owner=OTHER))['remaining_count'],1)
        jobs.read_for_batch(OWNER,[B],[Z])
        self.assertEqual(self.web.call_count,4)
        self.assertEqual(jobs.action('cached',self.request([B]))['cached_count'],1)
        self.time+=EVIDENCE_TTL
        self.assertEqual(jobs.action('cached',self.request([A]))['remaining_count'],1)

    def test_only_a_requested_handle_with_legacy_uncertain_managed_authorization_is_reread(self):
        old=roster(A,OWNER)
        old['accounts'][0].update(eligible=None,authorization_status='on_delivery',
            reason='官方显示「投放即生效 / 已开启托管授权」，当前尚未显示已生效授权。')
        pending=roster(C,OWNER)
        pending['accounts'][0].update(eligible=None,authorization_status='unverified',reason='状态尚待核实')
        self.web.side_effect=[old,roster(B,OWNER),pending,roster(A,OWNER)]
        request=self.request([A,B,C],handles=[X],read_mode='web')
        first=self.run_job(self.jobs(),request)
        self.assertEqual([r['selection_ready'] for r in first['rows']],[False,True,False])
        self.time+=2
        reread=self.run_job(self.jobs(),request)
        self.assertEqual([r['selection_ready'] for r in reread['rows']],[True,True,False])
        self.assertEqual([c.args[0] for c in self.web.call_args_list],[A,B,C,A])

    def test_recent_failure_later_and_after_restart_stays_manual_until_explicit_retry(self):
        self.web.side_effect=[roster(A,OWNER),ValueError('后台无法读取。'),roster(A,OWNER)]
        req=self.request([A])
        jobs=self.jobs()
        self.run_job(jobs,req)
        failed=self.run_job(jobs,{**req,'force_refresh':True})
        self.assertEqual((failed['rows'][0]['status'],failed['read_count']),('failed',1))
        self.time+=EVIDENCE_TTL*2
        jobs=self.jobs()
        remembered=self.run_job(jobs,req)
        row=remembered['rows'][0]
        self.assertEqual((row['cache_source'],row['status'],remembered['read_count']),('attempt','failed',0))
        self.assertLess(row['retry_after_at'],self.time)
        self.assertFalse(row['selection_ready'])
        self.assertIn('后台无法读取',row['diagnostic']['reason'])
        self.done.clear()
        jobs.action('retry',{'job_id':remembered['job_id'],'product_ids':[A]})
        self.assertTrue(self.done.wait(3))
        self.assertTrue(jobs.action('status')['rows'][0]['selection_ready'])
        self.assertEqual(self.web.call_count,3)

    def test_account_and_product_scoped_platform_outcome_can_only_be_rechecked_explicitly(self):
        unavailable=SessionError('商品为非卖品，暂不支持投放。',code='product_unavailable',kind='qianchuan')
        unavailable.product_id,unavailable.account_id=A,OWNER
        self.web.side_effect=[unavailable,roster(A,OWNER)]
        jobs=self.jobs()
        initial=jobs.read_for_batch(OWNER,[A],[X])[A]
        self.assertEqual(initial['product_outcome'],'product_unavailable')
        cached=self.jobs().read_for_batch(OWNER,[A],[Z])[A]
        self.assertEqual((cached['status'],cached['cache_source']),('skipped','local'))
        again=jobs.read_for_batch(OWNER,[A],[Z],force_refresh=True)[A]
        self.assertTrue(again['selection_ready'])
        self.assertEqual(self.web.call_count,2)

    def test_old_selection_has_its_original_time_exact_group_and_never_beats_a_new_failure(self):
        stamp=self.time-3600
        old={'source':'legacy_batch','evidence_scope':'selection','selection_ready':True,'evidence_at':stamp,
             'expires_at':stamp+EVIDENCE_TTL,'legacy_origin':'saved_selection','evidence_handles':[X,Y],
             'accounts':[{'id':X,'eligible':None},{'id':Y,'eligible':None}]}
        def legacy(owner,pids,handles):
            return {p:{**old,'product_id':p,'account_id':OWNER} for p in pids}
        jobs=self.jobs(legacy_roster=legacy)
        req=self.request([A],handles=[Y,X])
        snap=self.run_job(jobs,req)
        row=snap['rows'][0]
        self.assertEqual((snap['legacy_count'],snap['read_count'],row['evidence_at']),(1,0,stamp))
        self.assertFalse(row['roster_complete'])
        self.assertTrue(all(candidate['mall'] is None for candidate in row['accounts']))
        self.assertTrue(all(candidate['eligible'] is None for candidate in row['accounts']))
        self.assertEqual(jobs.action('cached',self.request([A],handles=[X]))['remaining_count'],1)
        self.assertEqual(jobs.action('cached',self.request([A],owner=OTHER))['remaining_count'],1)
        self.web.side_effect=ValueError('本次读取失败。')
        self.run_job(jobs,{**req,'force_refresh':True})
        self.assertEqual(self.run_job(jobs,req)['attempt_count'],1)
        self.assertEqual(self.web.call_count,1)

    def test_rate_limit_stops_dispatch_across_restarts_until_manual_retry_after_platform_delay(self):
        def quota(pid,owner):
            return {**roster(pid,owner),'rate_limited':True,'retry_after':1800,'message':'千川 40100 接口限流。'}
        api=Mock(side_effect=quota)
        rowset=self.run_job(self.jobs(api_reader=api),self.request([A,B,C]))
        self.assertEqual((rowset['read_count'],rowset['undispatched_count']),(1,2))
        self.assertEqual(api.call_count,1)
        self.web.assert_not_called()
        api.side_effect=lambda pid,owner:{**roster(pid,owner),'source':'api'}
        self.time+=1799
        jobs=self.jobs(api_reader=api)
        self.run_job(jobs,self.request([B],force_refresh=True))
        self.assertEqual(api.call_count,1)
        self.time+=2
        self.assertEqual(self.run_job(jobs,self.request([A]))['read_count'],0)
        restored=self.run_job(jobs,self.request([A],force_refresh=True))
        self.assertEqual((api.call_count,restored['read_count']),(2,1))
        self.assertTrue(restored['rows'][0]['selection_ready'])
        self.run_job(jobs,self.request([C],force_refresh=True,read_mode='web'))
        self.assertEqual(api.call_count,2)
        self.web.assert_called_once_with(C,OWNER)

    def test_cancel_persists_completed_rows_and_leaves_unread_products_stopped(self):
        entered,release=threading.Event(),threading.Event()
        self.addCleanup(release.set)
        def reader(pid,owner):
            if pid==B:
                entered.set()
                release.wait(3)
            return roster(pid,owner)
        self.web.side_effect=reader
        jobs=self.jobs()
        req=self.request([A,B,C])
        mid=jobs.action('start',req)
        self.assertTrue(entered.wait(2))
        self.assertTrue(self.jobs().action('cached',self.request([A]))['rows'][0]['selection_ready'])
        jobs.action('cancel',{'job_id':mid['job_id']})
        release.set()
        self.assertTrue(self.done.wait(3))
        result=self.run_job(self.jobs(),req)
        self.assertEqual([(r['status'],r.get('cache_source')) for r in result['rows']],
                         [('complete','local'),('complete','local'),('cancelled','attempt')])
        self.assertEqual(self.web.call_count,2)

    def test_explicit_owner_permission_or_outage_dispatches_only_first_product(self):
        for owner,kind in [(OWNER,'permission_denied'),(OTHER,'service_unavailable')]:
            with self.subTest(kind=kind):
                api=Mock(side_effect=lambda p,o:{**roster(p,o),kind:True,'message':'该账户接口不可用。'})
                snap=self.run_job(self.jobs(api_reader=api),self.request([A,B,C],owner=owner))
                self.assertEqual((snap['read_count'],snap['undispatched_count']),(1,2))
                self.assertTrue(all(not row['selection_ready'] and row['api_issue']==kind for row in snap['rows']))
                api.assert_called_once_with(A,owner)
        self.web.assert_not_called()

    def test_unrelated_uncertainty_does_not_put_saved_success_in_default_retry(self):
        def partial(pid,owner):
            row=roster(pid,owner)
            row['accounts'][-1]['eligible']=None
            return row
        self.web.side_effect=partial
        jobs=self.jobs()
        req=self.request([A])
        result=self.run_job(jobs,req)
        self.assertTrue(result['rows'][0]['selection_ready'])
        self.assertEqual(result['retry_product_ids'],[])
        replay=self.run_job(jobs,req)
        self.assertEqual((replay['cached_count'],replay['read_count']),(1,0))
        switch=self.run_job(jobs,self.request([A],handles=[Y,Z]))
        self.assertEqual((switch['read_count'],switch['retry_product_ids']),(1,[A]))
        self.assertFalse(switch['rows'][0]['selection_ready'])
        self.assertEqual(self.run_job(jobs,self.request([A],handles=[X]))['read_count'],0)


if __name__=='__main__':
    unittest.main()
