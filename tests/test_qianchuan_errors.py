import sys
import tempfile
import time
import unittest
from unittest.mock import patch
from contextlib import contextmanager, nullcontext
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'source'))
from qianchuan_errors import failure_response,ProductDraftIssue,public_reason
from qianchuan_batch_accounts import BatchAccountJobs
from qianchuan_workbench_batch import WorkbenchBatch
from qianchuan_service import QianchuanService
from test_qianchuan_workbench_batch import FakePlatform


class DiagnosticsTests(unittest.TestCase):
    def test_public_reason_hides_bare_hex_and_keeps_twenty_digit_ids(self):
        product_id = '12345678901234567890'
        plan_id = '23456789012345678901'
        for length in (32, 64):
            with self.subTest(length=length):
                fake_private = ('FA01' * 16)[:length]
                reason = public_reason(f'商品 {product_id} 的计划 {plan_id} 查询失败（{fake_private}）。')
                self.assertEqual(reason, f'商品 {product_id} 的计划 {plan_id} 查询失败（[敏感信息已隐藏]）。')

    def test_desktop_bridges_redact_errors_and_keep_stale_reply_shape(self):
        from desktop import AppApi
        failure = RuntimeError('读取失败。access_token=fixture-private-value')
        expected = {'ok': False, 'error': '读取失败。[敏感信息已隐藏]'}
        with tempfile.TemporaryDirectory() as directory:
            api = AppApi(data_root=Path(directory))
            with patch.object(api._local_oauth, 'dispatch_service', side_effect=failure):
                self.assertEqual(api.qianchuan('status'), expected)
                self.assertEqual(api.qianchuan('scan'), {**expected, 'query_seq': 1})
            with patch('qianchuan_lookup_library.dispatch', side_effect=failure):
                self.assertEqual(api.qianchuan_lookup_settings('load', {}), expected)

            def stale(*_):
                api._latest_read.begin('scan')
                raise failure

            with patch.object(api._local_oauth, 'dispatch_service', side_effect=stale):
                self.assertEqual(api.qianchuan('scan'), {'ok': True, 'data': None, 'stale': True, 'query_seq': 2})

    def test_structured_read_errors_preserve_codes_but_never_make_submissions_retryable(self):
        from qianchuan_webview2 import SessionError
        for code in ('browser_timeout','navigation_timeout','navigation_failed','draft_read_unverified','material_read_unverified'):
            with self.subTest(code=code):
                error=SessionError('官方页面加载超时，请检查网络或重新打开专用登录。',code=code,kind='qianchuan')
                observed=failure_response(error,'draft')['diagnostic']
                self.assertEqual((observed['code'],observed['next_action']),(code,'resume_batch'))
                uncertain=failure_response(error,'publish',write_state='unknown')['diagnostic']
                self.assertEqual((uncertain['next_action'],uncertain['retryable']),('reconcile',False))

    def test_shop_login_recovers_to_store_and_catalog_even_through_old_alias(self):
        for stage,data in [('background',{'kind':'shop'}),('background',{'kind':'catalog'}),('catalog',{})]:
            with self.subTest(stage=stage,data=data):
                diag=failure_response(ValueError('官方登录已过期。'),stage,data)['diagnostic']
                self.assertEqual((diag['code'],diag['kind']),('login_required','catalog'))
                self.assertIn('店铺',diag['recovery'])
                self.assertNotIn('广告账户',diag['recovery'])
        qc=failure_response(ValueError('官方登录已过期。'),'background',{'kind':'qianchuan'})['diagnostic']
        self.assertEqual(qc['kind'],'qianchuan')
        self.assertIn('广告账户',qc['recovery'])

    def test_typed_evidence_defines_login_stage_and_authoritative_kind(self):
        for code in ('login_required','login_verification','shop_selection','account_selection',
                     'permission_required','page_loading','account_mismatch','session_busy'):
            kind='qianchuan' if code=='account_selection' else 'catalog'
            exc=RuntimeError('已返回官方页面，登录状态待核对。')
            exc.code,exc.kind=code,kind
            diag=failure_response(exc,'background',{'kind':'qianchuan'})['diagnostic']
            self.assertEqual((diag['code'],diag['kind']),(code,kind))
            if kind=='catalog':
                self.assertNotIn('广告账户',diag['recovery'])
            uncertain=failure_response(exc,'publish',write_state='unknown')['diagnostic']
            self.assertEqual((uncertain['next_action'],uncertain['retryable']),('reconcile',False))

    def test_old_business_page_permission_and_loading_issues_do_not_become_login_prompts(self):
        cases=[('已登录的商家账号暂无此页面权限。','permission_required'),
               ('当前商家账号没有访问这一业务页面的权限。','permission_required'),
               ('已登录，商品管理页面正在加载。','page_loading'),
               ('未能验证抖店商品管理，请在专用登录页核对。','login_verification'),
               ('已登录，但当前店铺与所选店铺不符。','account_mismatch'),
               ('登录成功后，网络连接中断。','connection'),
               ('正在登录，等待另一项任务结束后继续。','session_busy'),
               ('请选择目标店铺。','shop_selection')]
        for msg,expected in cases:
            with self.subTest(msg=msg):
                diag=failure_response(msg,'background',{'kind':'catalog'})['diagnostic']
                self.assertEqual(diag['code'],expected)
                self.assertNotIn('广告账户',diag['recovery'])

    def test_desktop_finish_shop_keeps_catalog_recovery_without_opening_a_browser(self):
        from desktop import AppApi
        from qianchuan_webview2 import SessionError
        with tempfile.TemporaryDirectory() as directory:
            api=AppApi(data_root=Path(directory))
            exc=SessionError('官方会话仍在验证。')
            exc.code,exc.kind='shop_selection','catalog'
            with patch.object(api._dedicated,'finish_login',side_effect=exc) as finish:
                response=api.qianchuan_background_session('finish',{'kind':'shop'})
            finish.assert_called_once_with('catalog')
            self.assertIsNone(api._dedicated._host)
            self.assertEqual(response['diagnostic']['kind'],'catalog')
            self.assertIn('店铺',response['diagnostic']['recovery'])
            self.assertNotIn('广告账户',str(response))

    def test_expired_login_and_sensitive_exception_get_actionable_details(self):
        res=failure_response(ValueError('官方登录已过期。'),'accounts',{'product_id':'99112233'})
        self.assertFalse(res['ok'])
        diag=res['diagnostic']
        self.assertEqual((diag['product_id'],diag['code'],diag['write_state']),('99112233','login_required','none'))
        self.assertTrue(diag['retryable'])
        result=failure_response('后台返回 https://example.com/?token=private','lookup',{'plan_id':'...'}) 
        self.assertNotIn('private',str(result))
        self.assertEqual(result['diagnostic']['plan_id'],'')
        for stage in ('receipt','repair','roi','pause'):
            diag=failure_response('网络出现错误。',stage,write_state='unknown')['diagnostic']
            self.assertFalse(diag['retryable'])
            self.assertEqual(diag['next_action'],'reconcile')

    def test_mixed_read_failure_keeps_other_product_result_and_safe_retry(self):
        def read(pid,expected):
            if pid=='99112233':
                raise RuntimeError('官方未提供抖音号选择器。')
            return {'product_id':pid,'account_id':'88888888','accounts':[],'accounts_complete':True}
        jobs=BatchAccountJobs(nullcontext,None,read)
        x=jobs.action('start',{'product_ids':['99112233','99112244']})
        end=time.monotonic()+3
        while x['state']=='running' and time.monotonic()<end:
            time.sleep(.01)
            x=jobs.action('status')
        self.assertEqual(x['counts'],{'failed':1,'complete':1})
        self.assertEqual(x['retry_product_ids'],['99112233'])
        self.assertEqual(x['rows'][0]['diagnostic']['code'],'official_control')
        self.assertNotIn('diagnostic',x['rows'][1])

    def test_late_failed_preparation_does_not_rearm_an_unconfirmed_publish(self):
        with tempfile.TemporaryDirectory() as temp:
            db=QianchuanService(Path(temp)).database
            fake=FakePlatform()
            fake.timeout=True
            fake.visible=False
            cfg={'advertiser_id':fake.account,'product_ids':['99112233'],'account_ids':['first'],'budget':100,'roi':5}
            fast=WorkbenchBatch(db,fake.prepare,fake.view)
            late=WorkbenchBatch(db,fake.prepare,fake.view)
            batch=fast.preview(cfg)['batch_id']
            with patch('qianchuan_workbench_batch.time.sleep'):
                state=fast.publish(batch)
            self.assertEqual(state['rows'][0]['diagnostic']['next_action'],'reconcile')
            item=state['rows'][0]['item_id']
            # The batch now has a persistent single-writer lock. Simulate the late
            # completion at its actual write boundary instead of starting a second
            # publisher that is correctly rejected by that lock.
            late._write(batch,item,'needs_draft','未能核对官方草稿。')
            state=fast.publish(batch,resume=True)
            self.assertEqual(state['counts'],{'submitted':1})
            self.assertFalse(state['can_resume'])
            self.assertEqual(fake.submitted,['99112233'])
            fake.visible=True
            confirmed=fast.reconcile(batch)['rows'][0]
            self.assertEqual(confirmed['status'],'published')
            self.assertTrue(confirmed['plan_id'])
            late._write(batch,item,'product_failed','迟到的草稿校验错误。')
            retained=fast.status(batch)['rows'][0]
            self.assertEqual((retained['status'],retained['plan_id']),('published',confirmed['plan_id']))
            self.assertEqual(fake.submitted,['99112233'])

    def test_product_authorization_failure_does_not_block_remaining_publish_rows(self):
        with tempfile.TemporaryDirectory() as temp:
            db=QianchuanService(Path(temp)).database
            fake=FakePlatform()
            @contextmanager
            def prepare(req):
                if req['product_id']=='99112233':
                    raise ProductDraftIssue('该商品没有选中账号的投放授权。')
                with fake.prepare(req) as proof:
                    yield proof
            cfg={'advertiser_id':fake.account,'product_ids':['99112233','99112244'],
                 'account_ids':['first'],'budget':100,'roi':5}
            q=WorkbenchBatch(db,prepare,fake.view)
            batch=q.preview(cfg)['batch_id']
            self.assertEqual(q.publish(batch)['counts'],{'product_failed':1,'published':1})
            self.assertEqual(q.publish(batch,resume=True)['counts'],{'product_failed':1,'published':1})
            self.assertEqual(fake.submitted,['99112244'])
            q.prepare=fake.prepare
            self.assertEqual(q.publish(batch,resume=True,retry_failed=True,expected_products=['99112233'])['counts'],{'published':2})
            self.assertEqual(fake.submitted,['99112244','99112233'])


if __name__=='__main__':
    unittest.main()
