import ctypes
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))


@unittest.skipUnless(sys.platform=='win32','需要 Windows。')
class IsolationTests(unittest.TestCase):
    def test_missing_login_never_probes_existing_doudian_windows(self):
        from desktop import AppApi
        with tempfile.TemporaryDirectory() as folder:
            api=AppApi(data_root=folder)
            with patch('doudian_workbench._workbench_handles',side_effect=AssertionError('碰到普通抖店窗口')), patch('desktop.notify_task'):
                result=api.read_doudian_workbench()
                self.assertEqual(result['diagnostic']['code'],'login_required')
                error=api.qianchuan_batch_accounts('start',{'products':[]})
                self.assertEqual(error['diagnostic']['code'],'login_required')
                self.assertFalse(api.qianchuan_background_session('status')['data']['login_open'])
                self.assertFalse(api.qianchuan_background_window('bind',{'window_id':'123'})['ok'])

    def test_expired_native_handle_cannot_enumerate_user_windows(self):
        from doudian_workbench import _workbench_handles
        from qianchuan_owned_surface import use_owned_surface
        with self.assertRaisesRegex(RuntimeError,'专用后台窗口已关闭'):
            with use_owned_surface({'hwnd':0,'pid':os.getpid()}):
                _workbench_handles(inspect_all=True)
        wrong={'hwnd':ctypes.windll.user32.GetDesktopWindow(),'pid':os.getpid()+1}
        with self.assertRaisesRegex(RuntimeError,'专用后台窗口已关闭'):
            with use_owned_surface(wrong):
                _workbench_handles()

    def test_batch_roster_requires_explicit_api_route_and_keeps_it_on_retry(self):
        from desktop import AppApi
        owner,other,pid='10000001','10000002','2000000000000004012'
        with tempfile.TemporaryDirectory() as folder:
            api=AppApi(data_root=folder)
            api._qianchuan.primary=owner
            with patch.object(api._account_jobs,'action',return_value={'advertiser_id':owner,'read_mode':'api'}) as action, \
                 patch.object(api._dedicated,'require_ready') as require_web, \
                 patch.object(api._local_oauth,'dispatch_service') as api_read:
                self.assertTrue(api.qianchuan_batch_accounts('start',{'product_ids':[pid]})['ok'])
                action.assert_called_with('start',{'advertiser_id':owner,'product_ids':[pid],'read_mode':'web'})
                self.assertTrue(api.qianchuan_batch_accounts('start',{'product_ids':[pid],'read_mode':'api'})['ok'])
                action.assert_called_with('start',{'advertiser_id':owner,'product_ids':[pid],'read_mode':'api'})
                self.assertTrue(api.qianchuan_batch_accounts('retry',{'job_id':'current','product_ids':[pid]})['ok'])
                action.assert_called_with('retry',{'job_id':'current','product_ids':[pid],'read_mode':'api'})
                require_web.assert_not_called()
                self.assertIsNone(api._api_product_roster(pid,other))
                api_read.assert_not_called()
                api._api_product_roster(pid,owner)
                api_read.assert_called_once_with('product_roster',{'product_id':pid,'expected_advertiser_id':owner})
                self.assertTrue(api.qianchuan_batch_accounts('start',{'advertiser_id':other,'product_ids':[pid]})['ok'])
                action.assert_called_with('start',{'advertiser_id':other,'product_ids':[pid],'read_mode':'web'})
                require_web.assert_not_called()

    def test_connected_web_roster_prefers_web_and_cache_requires_no_connection(self):
        from desktop import AppApi
        owner,pid='10000001','2000000000000004012'
        with tempfile.TemporaryDirectory() as folder:
            api=AppApi(data_root=folder)
            api._qianchuan.primary=owner
            status={'ready':{'qianchuan':True},'account_id':owner}
            with patch.object(api._dedicated,'status',return_value=status), \
                 patch.object(api._dedicated,'require_ready',side_effect=AssertionError('登入不应用于本机读取')), \
                 patch.object(api._account_jobs,'action',return_value={}) as action:
                for kind in ('cached','start'):
                    self.assertTrue(api.qianchuan_batch_accounts(kind,{'advertiser_id':owner,'product_ids':[pid]})['ok'])
                    action.assert_called_with(kind,{'advertiser_id':owner,'product_ids':[pid],'read_mode':'web'})

    def test_running_read_survives_close_and_releases_lock_on_error(self):
        from desktop import AppApi
        with tempfile.TemporaryDirectory() as folder:
            api=AppApi(data_root=folder)
            api._window=Mock()
            with self.assertRaisesRegex(ValueError,'模拟'):
                with api._workbench_access():
                    self.assertFalse(api._on_closing())
                    api._window.minimize.assert_called_once()
                    raise ValueError('模拟读取中断')
            self.assertTrue(api._on_closing())

