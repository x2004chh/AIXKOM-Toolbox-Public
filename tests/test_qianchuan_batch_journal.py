"""Persist execution evidence without turning historical choices into authority."""
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from qianchuan_service import QianchuanService
from qianchuan_workbench_batch import WorkbenchBatch
from qianchuan_webview2 import SessionError
from qianchuan_batch_archive import read, write
import qianchuan_batch_journal as journal
from test_qianchuan_workbench_batch import FakePlatform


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


class BatchJournalTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.db = QianchuanService(Path(directory.name)).database
        self.owner = '2000000000000857'
        self.queue = WorkbenchBatch(self.db)
        self.state = self.queue.preview(dict(advertiser_id=self.owner, product_ids=['3855800000000000000', '2000000000000003601'],
            account_ids=['demo002'], budget=300, roi=7.99))
        self.batch = self.state['batch_id']
        self.items = [r['item_id'] for r in self.state['rows']]

    def test_exact_run_consent_error_code_and_old_attempt_survive_new_run(self):
        with self.db() as db:
            write(db, self.batch, self.owner, {'run_token': 'first', 'title': '我的任务'})
            journal.begin(db, self.batch, self.owner, self.items[:1], 'remaining', True, lambda: 10)
            journal.attempt(db, self.batch, self.owner, self.items[0], lambda: 11)
            journal.attempt(db, self.batch, self.owner, self.items[1], lambda: 12)
            error = SessionError('抖音号候选分页没有刷新。', code='author_picker_unverified', kind='qianchuan')
            journal.outcome(db, self.batch, self.owner, self.items[0], 'needs_draft', str(error), lambda: 13, error=error)
            journal.finish(db, self.batch, self.owner, lambda: 14)
            value = read(db, self.batch, self.owner)
            self.assertEqual(value['last_run']['finished_at'], 14)
            self.assertEqual(value['last_run']['item_ids'], self.items[:1])
            self.assertNotIn(self.items[1], value['item_attempts'])
            value['run_token'] = 'second'
            write(db, self.batch, self.owner, value)
            journal.begin(db, self.batch, self.owner, self.items[1:], 'queue', False, lambda: 15)
            journal.attempt(db, self.batch, self.owner, self.items[1], lambda: 16)
            value = read(db, self.batch, self.owner)
        rows = [dict(item_id=self.items[0], status='needs_draft'), dict(item_id=self.items[1], status='ready')]
        last = journal.attach(value, rows)
        self.assertFalse(last['accept_delivery_conflicts'])
        self.assertTrue(rows[0]['attempt_run']['accept_delivery_conflicts'])
        self.assertEqual(rows[0]['recorded_diagnostic']['code'], 'author_picker_unverified')
        self.assertEqual(rows[0]['last_attempt']['attempt_count'], 1)
        self.assertEqual(value['title'], '我的任务')
        self.assertFalse(rows[1]['last_attempt']['accept_delivery_conflicts'])

    def test_receipt_update_does_not_invent_consent_and_private_error_is_not_stored(self):
        with self.db() as db:
            journal.outcome(db, self.batch, self.owner, self.items[0], 'unknown', '回执尚未确认。', lambda: 1)
            self.assertNotIn('item_attempts', read(db, self.batch, self.owner))
            write(db, self.batch, self.owner, {'run_token': 'audit'})
            journal.begin(db, self.batch, self.owner, self.items[:1], 'queue', False, lambda: 1)
            journal.attempt(db, self.batch, self.owner, self.items[0], lambda: 2)
            secret = '错误 https://example.test/?token=private-test-value'
            journal.outcome(db, self.batch, self.owner, self.items[0], 'needs_draft', secret, lambda: 3,
                error=RuntimeError(secret))
            value = read(db, self.batch, self.owner)
            self.assertNotIn('private-test-value', str(value))
            journal.outcome(db, self.batch, self.owner, self.items[0], 'published', '已核实发布。', lambda: 4)
            self.assertIsNone(read(db, self.batch, self.owner)['item_attempts'][self.items[0]]['diagnostic'])
        before = self.queue.status(self.batch, owner=self.owner)
        self.assertEqual(before['counts'], {'ready': 2})
        self.assertTrue(before['can_publish'])

    def test_approved_conflict_flag_survives_retry_and_receipt_is_not_treated_as_failure(self):
        platform = FakePlatform()
        platform.account = self.owner
        products = ['2000000000000003700', '2000000000000003801', '2000000000000003902']
        requests = []
        @contextmanager
        def prepare(request):
            requests.append((request['product_id'], request['accept_delivery_conflicts']))
            if len(requests) == 1:
                error = SessionError('抖音号候选分页没有刷新。', code='author_picker_unverified', kind='qianchuan')
                raise error
            with platform.prepare(request) as prepared:
                yield prepared
        find = platform.find
        def find_except_pending(record):
            return None if record['product'] == products[1] else find(record)
        platform.find = find_except_pending
        queue = WorkbenchBatch(self.db, prepare=prepare, plans=platform.view,
            final_plans=lambda owner, ps, hs, **kw: dict.fromkeys(ps, 'new'))
        first = queue.preview(dict(advertiser_id=self.owner, product_ids=products, account_ids=['demo002'], budget=300, roi=7.99))
        bid = first['batch_id']
        with self.db() as db:
            db.execute("UPDATE qc_workbench_batch_items SET stage='delivery_conflict',message='已取消千川的互斥确认，本款尚未发布。' WHERE batch=? AND product=?",
                       (bid, products[2]))
            db.execute('UPDATE qc_workbench_batches SET started=1 WHERE batch=?', (bid,))
        ids = [r['item_id'] for r in first['rows']]
        with patch('qianchuan_workbench_batch.time.sleep'):
            state = queue.publish(bid, owner=self.owner, resume=True, expected_items=ids,
                                  scope='remaining', accept_delivery_conflicts=True)
        self.assertEqual(requests, [(products[0], True), (products[1], True), (products[2], True), (products[0], True)])
        self.assertEqual(state['counts'], {'published': 2, 'submitted': 1})
        self.assertEqual(platform.submitted.count(products[1]), 1)
        self.assertEqual(state['last_run']['item_ids'], ids)
        self.assertTrue(state['last_run']['accept_delivery_conflicts'])
        self.assertIsNotNone(state['last_run']['finished_at'])
        for row in state['rows']:
            self.assertTrue(row['last_attempt']['accept_delivery_conflicts'])
        self.assertEqual(state['rows'][0]['last_attempt']['attempt_count'], 2)
        pending = state['rows'][1]
        self.assertEqual(pending['guidance']['retry_kind'], 'receipt_only')
        self.assertNotIn('retry_failed', pending['guidance']['retry_kind'])


if __name__ == '__main__':
    unittest.main()
