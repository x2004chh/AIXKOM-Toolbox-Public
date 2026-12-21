import json
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))

from desktop import AppApi
from qianchuan_lookup_library import dispatch, save_review
from qianchuan_service import QianchuanService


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


class ReviewSourcePersistence(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.service = QianchuanService(self.root)
        self.owner = '1111111111111111'
        self.pid = '2000000000000002010'
        self.other = '2000000000000002111'
        self.actor = {'id': 'demo002', 'name': '男装'}

    def result(self, source=None, *, ids=None, scope='本次核对范围'):
        result = dict(advertiser_id=self.owner, accounts=[self.actor], scope=scope,
                      items=[dict(id=pid, name='样衣', status='missing',
                                  accounts=[dict(self.actor, status='missing', plan_ids=[])],
                                  product_plans=dict(status='none', plan_ids=[]))
                             for pid in (ids or [self.pid])])
        if source is not None:
            result['source'] = source
        return result

    def saved(self, key='last_review', owner=None):
        # Reopen the database, as the UI does after a restart or channel change.
        reopened = QianchuanService(self.root)
        return dispatch(reopened.database, 'load', dict(owner=owner or self.owner))[key]

    def test_each_explicit_source_survives_reopen_without_inference(self):
        for source, expected in [('scan', 'web'), ('web', 'web'), ('api', 'api'),
                                 ('dual', 'dual'), (None, 'legacy'), ('unknown', 'legacy')]:
            with self.subTest(source=source):
                save_review(self.service.database, self.result(source), captured_at=100)
                saved = self.saved()
                self.assertEqual(saved['source'], expected)
                self.assertEqual(saved['items'][0]['source'], expected)
                self.assertEqual(saved['items'][0]['source_scope'], '本次核对范围')
                self.assertIsNone(self.saved(owner='2222222222222222'))

    def test_supplement_retains_each_row_origin_and_checked_time(self):
        save_review(self.service.database, self.result('scan', scope='网页登录范围'), 100)
        save_review(self.service.database, self.result('api', ids=[self.other], scope='API 范围'),
                    120, supplement=True)
        saved = self.saved()
        self.assertEqual(saved['source'], 'mixed')
        self.assertEqual([(r['id'], r['source'], r['source_scope'], r['checked_at'])
                          for r in saved['items']],
                         [(self.pid, 'web', '网页登录范围', 100),
                          (self.other, 'api', 'API 范围', 120)])
        # Updating one old row can legitimately make the whole list API again.
        save_review(self.service.database, self.result('api', scope='第二次 API 范围'),
                    130, supplement=True)
        saved = self.saved()
        self.assertEqual(saved['source'], 'api')
        self.assertEqual([r['checked_at'] for r in saved['items']], [130, 120])
        self.assertEqual(saved['items'][1]['source_scope'], 'API 范围')

    def test_legacy_scope_never_becomes_fabricated_api_or_web_provenance(self):
        old = dict(owner=self.owner, at=80, scope='千川开放平台 · 已登录千川',
                   accounts=[self.actor], items=[dict(id=self.pid, name='样衣', status='missing',
                   accounts=[dict(self.actor, status='missing', plan_ids=[])], plan_ids=[], product_status='none')])
        with self.service.database() as db:
            db.execute('INSERT INTO qc_preferences(account,name,value) VALUES(?,?,?)',
                       ('lookup:' + self.owner, 'last_review', json.dumps(old)))
        save_review(self.service.database, self.result('scan', ids=[self.other]), 120, supplement=True)
        saved = self.saved()
        self.assertEqual(saved['source'], 'mixed')
        self.assertEqual(saved['items'][0]['source'], 'legacy')
        self.assertEqual(saved['items'][0]['source_scope'], old['scope'])
        self.assertEqual(saved['items'][0]['checked_at'], 80)
        self.assertEqual(saved['items'][1]['source'], 'web')

    def test_imported_record_overrides_upstream_labels_but_not_live_review(self):
        save_review(self.service.database, self.result('api'), 100)
        imported = self.result('dual')
        imported['items'][0]['source'] = 'scan'
        save_review(self.service.database, imported, 120, imported=True)
        self.assertEqual(self.saved()['source'], 'api')
        record = self.saved('plan_import')
        self.assertEqual(record['source'], 'import')
        self.assertEqual(record['items'][0]['source'], 'import')

    def test_explicit_per_row_sources_remain_distinct_and_stale_reads_do_not_replace_them(self):
        result = self.result('dual', ids=[self.pid, self.other])
        result['items'][0].update(source='api', source_scope='首款接口核对')
        result['items'][1].update(source='web', source_scope='次款网页核对')
        save_review(self.service.database, result, 150)
        before = self.saved()
        self.assertEqual(before['source'], 'mixed')
        self.assertEqual([r['source'] for r in before['items']], ['api', 'web'])
        save_review(self.service.database, self.result('scan'), 100, supplement=True)
        self.assertEqual(self.saved(), before)

    def test_excluded_rows_do_not_leak_into_supplement_or_its_aggregate_origin(self):
        save_review(self.service.database, self.result('api'), 100)
        dispatch(self.service.database, 'exclude', dict(owner=self.owner, product_ids=[self.pid]))
        save_review(self.service.database, self.result('scan', ids=[self.other]), 120, supplement=True)
        saved = self.saved()
        self.assertEqual(saved['source'], 'web')
        self.assertEqual([r['id'] for r in saved['items']], [self.other])

    def test_real_api_bridge_marks_and_persists_its_actual_path(self):
        app = AppApi(data_root=self.root)
        app._local_oauth.dispatch_service = Mock(return_value=self.result())
        app._notify = Mock()
        reply = app.qianchuan('lookup_plans', dict(expected_advertiser_id=self.owner))
        self.assertTrue(reply['ok'], reply)
        self.assertEqual(reply['data']['source'], 'api')
        self.assertEqual(self.saved()['source'], 'api')
        app._local_oauth.dispatch_service.assert_called_once_with(
            'lookup_plans', dict(expected_advertiser_id=self.owner))

    def test_real_web_and_dual_bridges_preserve_explicit_path(self):
        app = AppApi(data_root=self.root)
        app._notify = Mock()
        app._dedicated_reader.plan_relations = Mock(return_value=dict(
            plans=[], advertiser_id=self.owner, source='workbench_current_plans',
            complete=True, lookup='plan_index', scope_verified=True, total=0, read_count=0,
            scope='网页登录范围', captured_at=time.time()))
        api = self.result()
        api.update(complete=True, warnings=[])
        app._local_oauth.dispatch_service = Mock(return_value=api)
        payload = dict(product_ids=[self.pid], account_ids=['demo002'],
                       expected_account_id=self.owner)
        for action, expected in [('scan', 'web'), ('dual', 'dual')]:
            with self.subTest(action=action):
                reply = app.qianchuan_workbench_lookup(action, payload)
                self.assertTrue(reply['ok'], reply)
                self.assertEqual(reply['data']['source'], action)
                self.assertEqual(self.saved()['source'], expected)
                self.assertEqual(self.saved()['items'][0]['source'], expected)

    def test_dual_attempt_persists_only_the_source_that_actually_returned_bound_evidence(self):
        app = AppApi(data_root=self.root)
        app._notify = Mock()
        snapshot = dict(plans=[], advertiser_id=self.owner, source='workbench_current_plans',
                        complete=True, lookup='plan_index', scope_verified=True, total=0, read_count=0,
                        scope='网页登录范围', captured_at=time.time())
        api_result = self.result()
        api_result.update(complete=True, warnings=[])
        web = app._dedicated_reader.plan_relations = Mock(return_value=snapshot)
        api = app._local_oauth.dispatch_service = Mock(return_value=api_result)
        payload = dict(product_ids=[self.pid], account_ids=['demo002'], expected_account_id=self.owner)
        for broken, expected in [('api', 'web'), ('web', 'api'), ('wrong_owner', 'web')]:
            with self.subTest(broken=broken):
                web.side_effect = OSError('网页未读到') if broken == 'web' else None
                api.side_effect = OSError('接口未读到') if broken == 'api' else None
                api.return_value = dict(api_result, advertiser_id='2222222222222222') if broken == 'wrong_owner' else api_result
                reply = app.qianchuan_workbench_lookup('dual', payload)
                self.assertTrue(reply['ok'], reply)
                self.assertEqual(reply['data']['source'], expected)
                self.assertEqual(self.saved()['source'], expected)
                self.assertEqual(self.saved()['items'][0]['source'], expected)


if __name__ == '__main__':
    unittest.main()
