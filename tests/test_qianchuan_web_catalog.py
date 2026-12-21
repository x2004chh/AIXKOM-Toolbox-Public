import shutil
import tempfile
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
from unittest.mock import patch

from test_qianchuan_web_plans import CHROME, PLAYWRIGHT, fixture
from qianchuan_web_catalog import read_catalog


class LatestReadTests(unittest.TestCase):
    def test_account_switch_invalidates_running_scan_before_new_scan_starts(self):
        from desktop import AppApi

        with tempfile.TemporaryDirectory() as root:
            api = AppApi(data_root=root)

            def scan(*_):
                response = api.qianchuan_local_oauth('select',{'advertiser_id':'102'})
                self.assertTrue(response['ok'])
                return {'items':[{'id':'101'}],'plans':[]}

            with patch.object(api._local_oauth,'dispatch_service',side_effect=scan), \
                 patch.object(api._local_oauth,'dispatch',return_value={'phase':'connected'}):
                result = api.qianchuan('scan',{'expected_advertiser_id':'101'})
            self.assertEqual(result,{'ok':True,'data':None,'stale':True,'query_seq':1})

    def test_old_catalog_does_not_replace_latest_cached_list(self):
        from desktop import AppApi

        with tempfile.TemporaryDirectory() as root:
            api = AppApi(data_root=root)
            entered = threading.Event()
            release = threading.Event()
            older = {'items':[{'id':'101'}]}
            newer = {'items':[{'id':'102'}]}

            def read_old():
                entered.set()
                if not release.wait(5):
                    raise AssertionError('test did not release the old catalog read')
                return older

            replies = iter((read_old, lambda: newer))

            with patch.object(api,'_workbench_access',side_effect=nullcontext), \
                 patch.object(api._dedicated_reader,'catalog',side_effect=lambda: next(replies)()), \
                 patch('qianchuan_product_styles.record_shop_read') as save, \
                 ThreadPoolExecutor(max_workers=1) as worker:
                old = worker.submit(api.read_doudian_workbench,True)
                try:
                    self.assertTrue(entered.wait(3))
                    result = api.read_doudian_workbench(True)
                    self.assertEqual(result['items'], newer['items'])
                finally:
                    release.set()
                reply = old.result()
                self.assertTrue(reply['stale'])
                self.assertNotIn('items',reply)
                save.assert_called_once_with(api._qianchuan.database,newer)

    def test_late_old_advertiser_reply_cannot_publish_over_new_lookup(self):
        from desktop import AppApi

        for old_fails in (False, True):
            with self.subTest(old_fails=old_fails), tempfile.TemporaryDirectory() as root:
                api = AppApi(data_root=root)
                waiting = threading.Event()
                release = threading.Event()

                def lookup(action, payload):
                    if payload['expected_advertiser_id'] == '101':
                        waiting.set()
                        if not release.wait(5):
                            raise AssertionError('test did not release the old query')
                        if old_fails:
                            raise ValueError('old failure')
                    return {'items': [payload['expected_advertiser_id']]}

                with patch.object(api._local_oauth,'dispatch_service',side_effect=lookup), \
                     patch.object(api,'_notify_lookup') as publish, patch.object(api,'_notify') as notify, \
                     ThreadPoolExecutor(max_workers=1) as worker:
                    old = worker.submit(api.qianchuan,'lookup_plans',{'expected_advertiser_id':'101'})
                    try:
                        self.assertTrue(waiting.wait(3))
                        new = api.qianchuan('lookup_plans',{'expected_advertiser_id':'102'})
                        self.assertEqual(new['data']['items'], ['102'])
                    finally:
                        release.set()
                    self.assertEqual(old.result(), {'ok':True,'data':None,'stale':True,'query_seq':1})
                    self.assertEqual(new['query_seq'], 2)
                    publish.assert_called_once_with(new['data'], supplement=False)
                    notify.assert_not_called()


@unittest.skipUnless(PLAYWRIGHT.is_dir() and CHROME.is_file() and shutil.which('node'),
                     '需要 Chromium 与 Playwright Core 运行离线渲染验证。')
class CatalogTests(unittest.TestCase):
    def test_two_pages_keep_full_ids_and_leading_zero_in_code(self):
        with fixture('', 'qianchuan_web_catalog.cjs') as page:
            result=read_catalog(page)
        self.assertTrue(result['complete'])
        self.assertEqual(result['total'],2)
        self.assertEqual([r['id'] for r in result['items']],['2000000000000002896','2000000000000002997'])
        self.assertEqual(result['items'][1]['product_code'],'086013')

    def test_zero_and_short_last_page_are_distinct(self):
        with fixture('empty','qianchuan_web_catalog.cjs') as page:
            self.assertEqual(read_catalog(page)['items'],[])
        with fixture('short','qianchuan_web_catalog.cjs') as page:
            with self.assertRaisesRegex(ValueError,'实际只核对到 2 款'):
                read_catalog(page)

