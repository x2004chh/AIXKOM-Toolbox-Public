"""Offline desktop acceptance: pause one task, run others, reopen, then resume it."""
import json
import sys
import tempfile
import unittest
from contextlib import contextmanager, nullcontext
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from desktop import AppApi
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


class TaskArchiveAcceptance(unittest.TestCase):
    def test_fifty_of_one_hundred_survives_other_owner_and_other_authors_and_restart(self):
        with tempfile.TemporaryDirectory() as directory:
            app = AppApi(data_root=Path(directory))
            platform = FakePlatform()
            owner, other = '2000000000000857', '2000000000000958'
            products = [str(3855800000000000000 + i) for i in range(100)]
            requests, paused = [], []
            def call(action, payload):
                reply = app.qianchuan_workbench_batch(action, payload)
                self.assertTrue(reply['ok'], reply)
                return reply['data']
            initial = call('preview', dict(advertiser_id=owner, product_ids=products,
                account_ids=['samplealpha1', 'demo002'], budget=300, roi=7.99))
            old = dict(batch_id=initial['batch_id'], advertiser_id=owner)
            with app._qianchuan.database() as db:
                original_config = json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',
                    (old['batch_id'],)).fetchone()[0])
            @contextmanager
            def prepare(request):
                platform.account = request['expected_account_id']
                requests.append({k: request[k] for k in ('product_id', 'account_ids', 'budget', 'roi', 'expected_account_id')})
                with platform.prepare(request) as (proof, submit):
                    def send():
                        result = submit()
                        if len(platform.submitted) == 50:
                            paused.append(call('archive', {**old, 'title': '两号合建 · 第一批'}))
                        return result
                    yield proof, send
            def hooks(target):
                from contextlib import ExitStack
                stack = ExitStack()
                stack.enter_context(patch.object(target, '_workbench_access', return_value=nullcontext()))
                stack.enter_context(patch.object(target, '_batch_prepare', side_effect=prepare))
                stack.enter_context(patch.object(target, '_batch_plan_view', side_effect=platform.view))
                stack.enter_context(patch.object(target, '_final_product_plans', side_effect=lambda a, ps, hs, **kw: dict.fromkeys(ps, 'new')))
                stack.enter_context(patch.object(target, '_notify'))
                return stack
            with hooks(app):
                first = call('publish', {**old, 'expected_item_ids': [r['item_id'] for r in initial['rows']]})
                self.assertEqual(first['counts'], {'published': 50, 'ready': 50})
                self.assertTrue(first['archived'])
                self.assertIsNone(first['activity'])
                self.assertFalse(first['can_resume'])
                self.assertEqual(len(paused), 1)
                self.assertTrue(paused[0]['pause_requested'])
                first_ids = {r['item_id']: r['plan_id'] for r in first['rows'] if r['plan_id']}
                other_batch = call('preview', dict(advertiser_id=other, product_ids=products[:2],
                    account_ids=['123456789'], budget=100, roi=5))
                second = call('publish', dict(batch_id=other_batch['batch_id'], advertiser_id=other,
                    expected_item_ids=[r['item_id'] for r in other_batch['rows']]))
                self.assertEqual(second['counts'], {'published': 2})
                different_authors = call('preview', dict(advertiser_id=owner, product_ids=products[:3],
                    account_ids=['123456789'], budget=200, roi=6))
                third = call('publish', dict(batch_id=different_authors['batch_id'], advertiser_id=owner,
                    expected_item_ids=[r['item_id'] for r in different_authors['rows']]))
                self.assertEqual(third['counts'], {'published': 3})
                saved = call('status', old)
                self.assertEqual(saved['counts'], first['counts'])
                self.assertEqual(saved['account_ids'], ['samplealpha1', 'demo002'])
                self.assertEqual(saved['title'], '两号合建 · 第一批')
                self.assertEqual({r['item_id']: r['plan_id'] for r in saved['rows'] if r['plan_id']}, first_ids)
            app = AppApi(data_root=Path(directory))
            with hooks(app):
                archives = call('archives', {})['archives']
                self.assertEqual({b['batch_id'] for b in archives}, {old['batch_id'], second['batch_id'], third['batch_id']})
                restored = call('restore', old)
                self.assertEqual(len(platform.submitted), 55)
                self.assertFalse(restored['archived'])
                self.assertEqual(restored['account_ids'], ['samplealpha1', 'demo002'])
                remaining = [r['item_id'] for r in restored['rows'] if r['status'] == 'ready']
                final = call('resume', {**old, 'expected_item_ids': remaining})
                self.assertEqual(final['counts'], {'published': 100})
                self.assertEqual(len(platform.submitted), 105)
                self.assertEqual({r['item_id']: r['plan_id'] for r in final['rows'] if r['item_id'] in first_ids}, first_ids)
                self.assertEqual([r['product_id'] for r in requests[55:]], products[50:])
                self.assertTrue(all(r['account_ids'] == ['samplealpha1', 'demo002'] and r['budget'] == '300'
                    and r['roi'] == '7.99' and r['expected_account_id'] == owner for r in requests[55:]))
                with app._qianchuan.database() as db:
                    saved_config = json.loads(db.execute('SELECT config FROM qc_workbench_batches WHERE batch=?',
                        (old['batch_id'],)).fetchone()[0])
                self.assertEqual(saved_config, original_config)

    def test_listing_and_reading_wrong_owner_do_not_acquire_merchant_session(self):
        with tempfile.TemporaryDirectory() as directory:
            app = AppApi(data_root=Path(directory))
            owner = '2000000000000857'
            state = app.qianchuan_workbench_batch('preview', dict(advertiser_id=owner,
                product_ids=['3855800000000000000'], account_ids=['123456789'], budget=100, roi=6))['data']
            with patch.object(app, '_workbench_access', side_effect=AssertionError('local archive accessed merchant session')):
                self.assertTrue(app.qianchuan_workbench_batch('archives', {})['ok'])
                wrong = dict(batch_id=state['batch_id'], advertiser_id='2000000000000958')
                for action in ('archive', 'restore', 'rename_archive'):
                    self.assertFalse(app.qianchuan_workbench_batch(action, {**wrong, 'title': '不能覆盖'})['ok'])
                current = app.qianchuan_workbench_batch('status', dict(batch_id=state['batch_id'], advertiser_id=owner))['data']
                self.assertEqual(current['counts'], {'ready': 1})
                self.assertEqual(current['rows'][0]['plan_id'], '')


if __name__ == '__main__':
    unittest.main()
