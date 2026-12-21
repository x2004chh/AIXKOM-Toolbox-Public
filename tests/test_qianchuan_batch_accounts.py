import contextlib
import sys
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_webview2 import SessionError
from workbench_quiet import BackgroundUnavailable, WindowInterrupted


A,B,C,D = (str(3700000000000000000+i) for i in (1,2,3,4))
OWNER='1800000000000001'
X,Y,Z='test_a','test_b','test_c'


def actor(key,valid=True,name='同名',mall=False):
    return {'id':key,'name':name,'eligible':valid,'mall':mall,'selected':False}


def result(pid,records,complete=True,owner=OWNER):
    return dict(product_id=pid,account_id=owner,accounts_complete=complete,accounts=records)


class BatchAccountTests(unittest.TestCase):
    def setUp(self):
        self.finished=threading.Event()
        self.notifications=[]
        self.held=False
        self.enters=0
        @contextlib.contextmanager
        def access():
            self.assertFalse(self.held)
            self.held=True
            self.enters+=1
            try:
                yield
            finally:
                self.held=False
        self.access=access

    def jobs(self,read,access=None):
        def notify(title,message):
            self.assertFalse(self.held)
            self.notifications.append((title,message))
            self.finished.set()
        return BatchAccountJobs(access or self.access,notify,read)

    def end(self,jobs):
        self.assertTrue(self.finished.wait(3),'worker did not reach its terminal state')
        self.finished.clear()
        return jobs.action('status',{})

    def test_complete_partial_unknown_and_explicit_ineligibility_are_per_product(self):
        expected={
            A:result(A,[actor(X),actor(Y,False)]),
            B:result(B,[actor(Y,True,mall=True),actor(Z,None)],False),
            C:result(C,[]),D:ValueError('本款暂不可读')}
        seen=[]
        def read(pid,owner):
            self.assertTrue(self.held)
            seen.append((pid,owner))
            value=expected[pid]
            if isinstance(value,Exception):raise value
            return value
        jobs=self.jobs(read)
        self.assertEqual(jobs.action('status')['state'],'idle')
        first=jobs.action('start',{'products':[{'id':A,'name':'商品甲'},A,B,C,D]})
        self.assertTrue(first['job_id'])
        snap=self.end(jobs)
        self.assertEqual(seen,[(A,None),(B,OWNER),(C,OWNER),(D,OWNER)])
        self.assertEqual((snap['total'],snap['processed'],snap['state'],snap['advertiser_id']),(4,4,'complete',OWNER))
        self.assertEqual([r['status'] for r in snap['rows']],['complete','partial','complete','failed'])
        self.assertEqual(snap['rows'][0]['name'],'商品甲')
        self.assertEqual(snap['retry_product_ids'],[B,D])
        self.assertEqual(len(snap['rows'][0]['accounts']),2)
        union={a['id']:a for a in snap['accounts']}
        self.assertEqual(set(union),{X,Y,Z})
        self.assertEqual(union[X]['eligible_product_ids'],[A])
        self.assertEqual(union[X]['ineligible_product_ids'],[C])
        self.assertEqual(union[X]['unknown_product_ids'],[B,D])
        self.assertEqual(union[Y]['eligible_product_ids'],[])
        self.assertEqual(union[Y]['ineligible_product_ids'],[A,C])
        self.assertEqual(union[Y]['unknown_product_ids'],[B,D])
        self.assertEqual(union[Y]['mall_product_ids'],[])
        self.assertEqual(union[Z]['unknown_product_ids'],[B,D])
        self.assertEqual(self.enters,1)
        self.assertEqual(len(self.notifications),1)
        snap['rows'][0]['accounts'].clear()
        self.assertEqual(len(jobs.action('status')['rows'][0]['accounts']),2)

    def test_cancel_then_retry_specific_rows_preserves_success_and_pinned_owner(self):
        entry,release=threading.Event(),threading.Event()
        self.addCleanup(release.set)
        seen=[]
        def read(pid,owner):
            seen.append((pid,owner))
            if pid==A:
                entry.set()
                release.wait(3)
            return result(pid,[actor(X)])
        jobs=self.jobs(read)
        req={'product_ids':[A,B,C],'advertiser_id':OWNER}
        jid=jobs.action('start',req)['job_id']
        self.assertTrue(entry.wait(2))
        self.assertEqual(jobs.action('start',req)['job_id'],jid)
        with self.assertRaises(ValueError):
            jobs.action('start',{'product_ids':[D]})
        with self.assertRaises(ValueError):
            jobs.action('retry',{'job_id':jid})
        self.assertTrue(jobs.action('cancel',{'job_id':jid})['cancel_requested'])
        release.set()
        snap=self.end(jobs)
        self.assertEqual([r['status'] for r in snap['rows']],['complete','cancelled','cancelled'])
        self.assertEqual((snap['state'],snap['processed']),('cancelled',1))
        with self.assertRaises(ValueError):
            jobs.action('retry',{'job_id':jid,'product_ids':[A]})
        jobs.action('retry',{'job_id':jid,'product_ids':[C,C]})
        snap=self.end(jobs)
        self.assertEqual(snap['retry_product_ids'],[B])
        self.assertEqual(snap['rows'][0]['account_id'],OWNER)
        jobs.action('retry',{'job_id':jid})
        snap=self.end(jobs)
        self.assertEqual([r['status'] for r in snap['rows']],['complete']*3)
        self.assertEqual(seen,[(A,OWNER),(C,OWNER),(B,OWNER)])
        self.assertEqual(len(self.notifications),3)
        self.assertEqual(self.enters,3)

    def test_no_cross_contamination_from_foreign_account_wrong_product_or_failure(self):
        def read(pid,owner):
            return {A:result(A,[actor(X)]), B:result(B,[actor(Y)],owner='1800000000000009'),
                    C:result(B,[actor(Y)]), D:result(D,[actor(Z)])}[pid]
        jobs=self.jobs(read)
        jobs.action('start',{'product_ids':[A,B,C,D]})
        snap=self.end(jobs)
        self.assertEqual([r['status'] for r in snap['rows']],['complete','failed','failed','complete'])
        self.assertEqual({a['id'] for a in snap['accounts']},{X,Z})
        self.assertEqual(snap['advertiser_id'],OWNER)
        self.assertFalse(snap['rows'][1]['accounts'])
        self.assertFalse(snap['rows'][2]['accounts'])

    def test_conflicts_unreadable_handles_and_unproven_empty_remain_unknown(self):
        jobs=self.jobs(lambda p,o:result(p,[actor(X),actor(X,False),actor('bad...'),actor(Y,None)]))
        jobs.action('start',{'product_ids':[A]})
        snap=self.end(jobs)
        row=snap['rows'][0]
        self.assertEqual(row['status'],'partial')
        self.assertEqual([a['eligible'] for a in row['accounts']],[None,None])
        self.assertEqual([a['id'] for a in snap['accounts']],[X,Y])
        jobs.reader=lambda p,o:result(p,[],False)
        jobs.action('retry',{'job_id':snap['job_id']})
        self.assertEqual(self.end(jobs)['rows'][0]['status'],'partial')
        jobs.reader=lambda p,o:result(p,[],True)
        jobs.action('retry',{'job_id':snap['job_id']})
        self.assertEqual(self.end(jobs)['rows'][0]['status'],'complete')

    def test_requested_pair_is_independent_of_another_accounts_on_delivery_permission(self):
        managed={**actor(Z,None),'authorization_status':'on_delivery','reason':'投放即生效，当前没有生效授权。'}
        jobs=self.jobs(lambda p,o:result(p,[actor(X),actor(Y),managed]))
        jobs.action('start',{'advertiser_id':OWNER,'product_ids':[A],'account_ids':[X,Y]})
        snap=self.end(jobs)
        row=snap['rows'][0]
        self.assertEqual((row['status'],row['roster_complete'],row['selection_ready']),('complete',True,True))
        self.assertFalse(row['accounts_complete'])
        self.assertEqual(row['selection_reason'],'')
        self.assertEqual(row['accounts'][2]['authorization_status'],'on_delivery')
        self.assertNotIn('待核对',self.notifications[-1][1])
        # The user can reselect the unverified third account and retry just this product.
        jobs.action('retry',{'job_id':snap['job_id'],'product_ids':[A],'account_ids':[X,Z]})
        row=self.end(jobs)['rows'][0]
        self.assertEqual((row['status'],row['selection_ready']),('partial',False))
        self.assertIn(Z,row['selection_reason'])
        self.assertIn('投放即生效',row['selection_reason'])

    def test_saved_batch_reader_preserves_job_and_checks_identities_and_full_pagination(self):
        fixtures={A:result(A,[actor(X),actor(Y),actor(Z,None)]),
                  B:result(B,[actor(X),actor(X),actor(Y)]),
                  C:result(C,[actor(X),actor(Y)],False),
                  D:result(D,[actor(X),actor(Z,None)])}
        jobs=self.jobs(lambda p,o:fixtures[p])
        rows=jobs.read_for_batch(OWNER,[A,B,C,D],[X,Y])
        self.assertEqual([r['selection_ready'] for r in rows.values()],[True,False,False,False])
        self.assertIn('不唯一',rows[B]['selection_reason'])
        self.assertIn('本款候选列表尚未完整',rows[C]['selection_reason'])
        self.assertIn(Y,rows[D]['selection_reason'])
        self.assertIn('没有该号',rows[D]['selection_reason'])
        self.assertEqual((jobs.action('status')['state'],self.enters,len(self.notifications)),('idle',0,0))
        with self.assertRaises(ValueError):jobs.read_for_batch(OWNER,[A],[X,X.upper()])

    def test_saved_batch_preserves_confirmations_when_workbench_is_interrupted(self):
        interrupted=WindowInterrupted('工作台已被用户接管')
        read=Mock(side_effect=[result(A,[actor(X)]),interrupted])
        rows=self.jobs(read).read_for_batch(OWNER,[A,B,C],[X])
        self.assertTrue(rows[A]['selection_ready'])
        self.assertTrue(all(rows[p]['status']=='cancelled' and not rows[p]['selection_ready'] for p in (B,C)))
        self.assertEqual(read.call_count,2)

    def test_only_scoped_official_negative_proofs_can_be_skipped_and_can_be_explicitly_reread(self):
        def negative(code,pid,owner):
            error=SessionError('商品为非卖品，暂不支持投放。',code=code,kind='qianchuan')
            error.product_id,error.account_id=pid,owner
            return error
        reader=Mock(side_effect=[negative('product_unavailable',A,OWNER),negative('product_no_match',B,OWNER),
                                 negative('product_unavailable',C,'1888888888888888'),negative('product_no_match',A,OWNER)])
        jobs=self.jobs(reader)
        jobs.action('start',{'advertiser_id':OWNER,'product_ids':[A,B,C,D],'account_ids':[X]})
        snap=self.end(jobs)
        a,b,c,d=snap['rows']
        self.assertEqual((a['status'],a['product_outcome'],a['selection_ready'],a['account_id']),('skipped','product_unavailable',False,OWNER))
        self.assertEqual((b['status'],b['product_outcome']),('skipped','product_no_match'))
        self.assertEqual(snap['recheck_product_ids'],[A,B])
        self.assertEqual(snap['retry_product_ids'],[C,D])
        self.assertEqual(snap['processed'],4)
        self.assertTrue(all(r['diagnostic']['code']=='product_search_unverified' and not r.get('product_outcome') for r in [c,d]))
        reader.side_effect=[result(A,[actor(X)])]
        jobs.action('retry',{'job_id':snap['job_id'],'product_ids':[A]})
        again=self.end(jobs)
        self.assertTrue(again['rows'][0]['selection_ready'])
        self.assertEqual(again['recheck_product_ids'],[B])

    def test_typed_web_service_failure_keeps_the_other_products_unqueried(self):
        reader=Mock(side_effect=SessionError('千川服务繁忙，请稍后重试',code='picker_service_error',kind='qianchuan'))
        jobs=self.jobs(reader)
        rows=jobs.read_for_batch(OWNER,[A,B,C],[X],read_mode='web')
        self.assertEqual(reader.call_count,1)
        self.assertTrue(rows[A]['read_attempted'])
        for row in (rows[B],rows[C]):
            self.assertFalse(row['read_attempted'])
            self.assertEqual(row['diagnostic']['code'],'picker_service_error')
            self.assertNotIn('product_outcome',row)

    def test_access_denied_job_can_retry_and_invalid_payload_never_reads(self):
        @contextlib.contextmanager
        def denied():
            raise ValueError('独立工作台正忙')
            yield
        raw=Mock(side_effect=lambda p,o:result(p,[]))
        jobs=self.jobs(raw,denied)
        for bad in [[],[3],[A,'3E+18'],['圈名'],[{}]]:
            with self.assertRaises(ValueError):
                jobs.action('start',{'product_ids':bad})
        with self.assertRaises(ValueError):jobs.action('start',{'product_ids':[A],'advertiser_id':'错误'})
        with self.assertRaises(ValueError):jobs.action('cancel',{})
        jobs.action('start',{'product_ids':[A,B]})
        snap=self.end(jobs)
        self.assertEqual([r['status'] for r in snap['rows']],['failed','failed'])
        self.assertTrue(all('正忙' in r['message'] for r in snap['rows']))
        raw.assert_not_called()
        jobs.access=self.access
        jobs.action('retry',{'job_id':snap['job_id']})
        self.assertTrue(all(r['status']=='complete' for r in self.end(jobs)['rows']))
        with self.assertRaises(ValueError):jobs.action('status',{'job_id':'不存在'})
        with self.assertRaises(ValueError):jobs.action('retry',{'job_id':snap['job_id']})
        self.assertEqual(raw.call_count,2)

    def test_draft_mismatch_is_product_local_but_window_interruption_stops_and_can_resume(self):
        exceptions={A:BackgroundUnavailable('当前草稿商品不匹配'),C:WindowInterrupted('工作台已被用户接管')}
        visited=[]
        def read(pid,owner):
            visited.append(pid)
            if pid in exceptions:
                raise exceptions[pid]
            return result(pid,[actor(Y)])
        jobs=self.jobs(read)
        jobs.action('start',{'product_ids':[A,B,C,D]})
        snap=self.end(jobs)
        self.assertEqual(visited,[A,B,C])
        self.assertEqual(snap['state'],'cancelled')
        self.assertEqual([r['status'] for r in snap['rows']],['failed','complete','cancelled','cancelled'])
        self.assertIn('尚未读取',snap['rows'][3]['message'])
        self.assertEqual(snap['retry_product_ids'],[A,C,D])
        exceptions.clear()
        jobs.action('retry',{'job_id':snap['job_id']})
        self.assertTrue(all(r['accounts_complete'] for r in self.end(jobs)['rows']))
        self.assertEqual(visited,[A,B,C,A,C,D])


if __name__=='__main__':
    unittest.main()
