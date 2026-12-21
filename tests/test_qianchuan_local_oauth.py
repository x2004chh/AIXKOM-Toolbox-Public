"""Offline callback and OAuth fixtures. No real browser, app credentials or upstream calls."""
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch
from urllib.parse import parse_qs, urlencode, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
import qianchuan_local_oauth as oauth
from qianchuan_grant_store import GrantStore
from qianchuan_local_oauth import LocalOAuth, OAuthError, REDIRECT_URI, exchange_token


def wait_for(check, timeout=3):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        result = check()
        if result:
            return result
        time.sleep(.01)
    raise AssertionError('fixture condition timed out')


def inventory(ids=(), *, complete=True, blocked=()):
    return {'advertisers': [{'id': str(x), 'name': '', 'workspace_ids': ['1000'], 'source': 'listed'}
                            for x in ids],
            'blocked_ids': list(blocked), 'workspaces': [], 'complete': complete,
            'message': '' if complete else '本次读取未完成'}


class LoopbackTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(oauth, '_ADDRESS', ('127.0.0.1', 0)))
        self.service = Mock()
        self.open = Mock(return_value=True)
        self.exchange = Mock(return_value={'access_token': 'fixture-token', 'advertiser_ids': [123]})
        self.discovery = Mock(side_effect=lambda _, ids, **kwargs: inventory(ids, complete=bool(ids)))
        self.flow = LocalOAuth(self.service, opener=self.open, exchange=self.exchange, discovery=self.discovery)
        self.addCleanup(self.flow.close)
        self.data = {'app_id': '12', 'app_secret': 'fixture-secret'}

    def start(self, **extra):
        state = self.flow.dispatch('start', {**self.data, **extra})
        self.assertEqual(state['phase'], 'waiting', state)
        self.callback_address = self.flow._listener.socket.getsockname()
        self.url = self.open.call_args.args[0]
        self.fields = parse_qs(urlsplit(self.url).query)
        self.nonce = self.fields['state'][0]
        self.assertGreaterEqual(len(self.nonce), 40)
        self.safe(state)

    def safe(self, data):
        data = str(data)
        for key in ('fixture-secret', 'fixture-auth-code', 'fixture-token', self.nonce):
            self.assertNotIn(key, data)

    def request(self, query='', method='GET', path='/oauth/qianchuan/callback', host='127.0.0.1:17645'):
        conn = http.client.HTTPConnection(*self.callback_address, timeout=2)
        try:
            conn.request(method, path + ('?' + query if query else ''), headers={'Host': host})
            res = conn.getresponse()
            return res.status, res.read().decode(), res.headers
        finally:
            conn.close()

    def receive(self):
        code, html, headers = self.request(urlencode({'state': self.nonce, 'auth_code': 'fixture-auth-code'}))
        self.assertEqual(code, 200)
        self.assertEqual(headers['Cache-Control'], 'no-store')
        self.safe(html)

    def phase(self, value):
        wait_for(lambda: self.flow.status()['phase'] == value)

    def refreshed(self):
        self.assertTrue(self.flow.dispatch('refresh')['refreshing'])
        wait_for(lambda: not self.flow.status()['refreshing'])
        return self.flow.status()

    def test_unique_account_and_replay(self):
        self.start()
        url = urlsplit(self.url)
        self.assertEqual((url.scheme, url.netloc, url.path),
                         ('https', 'qianchuan.jinritemai.com', '/openapi/qc/audit/oauth.html'))
        self.assertEqual(REDIRECT_URI, 'http://127.0.0.1:17645/oauth/qianchuan/callback')
        self.assertEqual(self.fields, {'app_id': ['12'], 'state': [self.nonce], 'redirect_uri': [REDIRECT_URI]})
        self.assertEqual(self.callback_address[0], '127.0.0.1')
        self.receive()
        self.phase('connected')
        self.exchange.assert_called_once_with('12', 'fixture-secret', 'fixture-auth-code')
        self.service.dispatch.assert_called_once_with('connect', {'token': 'fixture-token', 'advertiser_id': '123'})
        result = self.flow.dispatch('status')
        self.safe(result)
        self.assertEqual(result['advertiser_id'], '123')
        self.assertFalse(self.flow._nonce or self.flow._secret)
        self.assertTrue(result['can_switch'])
        self.assertIsNone(self.flow._listener)
        with self.assertRaises(OSError):
            self.request(urlencode({'state': self.nonce, 'auth_code': 'fixture-auth-code'}))

    def test_rejected_requests_never_close_listener_or_echo_callback(self):
        self.start()
        good = urlencode({'state': self.nonce, 'auth_code': 'fixture-auth-code'})
        cases = [({'query': 'state=x&auth_code=fixture-auth-code'}, 400), ({'query': good, 'host': 'wrong.local'}, 400),
                 ({'query': good, 'path': '/wrong'}, 404), ({'query': good + '&auth_code=again'}, 400),
                 ({'query': good + '&state=again'}, 400), ({'query': good, 'method': 'POST'}, 405),
                 ({'query': good + '&error=denied'}, 400), ({'query': good, 'method': 'BLAH'}, 501)]
        for args, expected in cases:
            with self.subTest(args=list(args)):
                status, html, _ = self.request(**args)
                self.assertEqual(status, expected)
                self.safe(html)
                self.assertEqual(self.flow.status()['phase'], 'waiting')
        self.exchange.assert_not_called()
        self.receive()
        self.phase('connected')

    def test_pasted_official_scopes_and_multiple_accounts(self):
        self.exchange.return_value['advertiser_ids'] = [123, 345, 123]
        options = {'app_id': '12', 'redirect_uri': REDIRECT_URI, 'state': 'old',
                   'scope': '["101","202"]', 'material_auth': '1'}
        self.start(authorization_url='https://ad.oceanengine.com/openapi/audit/oauth.html?' + urlencode(options))
        self.assertNotEqual(self.nonce, 'old')
        self.assertEqual(self.fields['scope'], [options['scope']])
        self.assertEqual(self.fields['material_auth'], ['1'])
        self.receive()
        self.phase('choose_account')
        self.assertEqual([row['id'] for row in self.flow.status()['advertisers']], ['123', '345'])
        self.service.dispatch.assert_not_called()
        with self.assertRaises(OAuthError):
            self.flow.dispatch('select', {'advertiser_id': '567'})
        result = self.flow.dispatch('select', {'advertiser_id': '345'})
        self.assertEqual(result['phase'], 'connected')
        self.safe(result)
        self.assertEqual(self.service.dispatch.call_args.args[1]['advertiser_id'], '345')

    def test_manual_account_checked_by_service_and_failure_is_safe(self):
        self.exchange.return_value = {'access_token': 'fixture-token'}
        self.start()
        self.receive()
        self.phase('choose_account')
        self.service.dispatch.side_effect = ValueError('fixture-token')
        failed = self.flow.select('891')
        self.assertEqual(failed['phase'], 'choose_account')
        self.safe(failed)
        self.service.dispatch.side_effect = None
        self.assertEqual(self.flow.select('123')['phase'], 'connected')

    def test_preselected_mismatch_requires_choice(self):
        self.start(advertiser_id='456')
        self.receive()
        self.phase('choose_account')
        self.service.dispatch.assert_not_called()
        self.assertEqual(self.flow.status()['advertiser_id'], '')
        self.assertEqual(self.flow.select('123')['phase'], 'connected')

    @unittest.skipUnless(os.name=='nt','Windows user encryption')
    def test_failed_replacement_preserves_connected_grant_and_diagnostics_without_disclosing_inputs(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        self.flow._store=GrantStore(root)
        self.start()
        self.receive()
        self.phase('connected')
        old=self.flow._store.load()
        request_id='202612011010205A9876543210'
        rejection=oauth._token_failure('exchange',dict(code=40002,message='permission denied: fixture-secret',
                                       request_id=request_id),403,['fixture-secret','fixture-auth-code'])
        self.exchange.side_effect=rejection
        self.start()
        self.service.disconnect_if_token.assert_not_called()
        self.receive()
        self.phase('connected')
        state=self.flow.status()
        self.assertEqual((state['advertiser_id'],state['saved']),('123',True))
        self.assertEqual((state['last_error']['stage'],state['last_error']['category'],state['last_error']['platform_code'],
                          state['last_error']['request_id']),('exchange','permission',40002,request_id))
        self.assertEqual(self.flow._store.load(),old)
        self.service.disconnect_if_token.assert_not_called()
        self.safe(state)
        self.exchange.side_effect=None
        self.start()
        self.assertEqual(self.flow.cancel()['phase'],'connected')
        self.assertEqual(self.flow._store.load(),old)
        self.start()
        self.exchange.return_value={'access_token':'different-token','advertiser_ids':[456]}
        self.receive()
        self.phase('connected')
        self.assertEqual(self.flow.status()['advertiser_id'],'456')
        self.assertIsNone(self.flow.status()['last_error'])
        self.service.disconnect_if_token.assert_called_once_with('fixture-token')

    @unittest.skipUnless(os.name=='nt','Windows user encryption')
    def test_refused_early_refresh_still_restores_current_access_and_expired_record_is_recoverable(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        record=oauth._grant(dict(access_token='fixture-current',refresh_token='fixture-renew',expires_in=600),
                            '12','fixture-secret')
        record.update(renew_at=time.time()-2,advertiser_id='123')
        rev,_=store.update(0,record)
        error=oauth._token_failure('refresh',{'code':40002,'message':'permission denied'},200,['fixture-renew'])
        renew=Mock(side_effect=error)
        old=LocalOAuth(self.service,store=store,opener=self.open,renew=renew,discovery=lambda *a,**kw:inventory([123]))
        self.addCleanup(old.close)
        wait_for(lambda:old.status()['phase']=='connected')
        self.assertEqual(old.status()['last_error']['category'],'permission')
        self.assertEqual(store.load(),(rev,record))
        self.assertFalse(old._can_rotate())
        old.close()
        record['expires']=time.time()-1
        revision,_=store.update(rev,record)
        flow=LocalOAuth(self.service,store=store,opener=self.open,renew=renew,discovery=lambda *a,**kw:inventory([123]))
        self.addCleanup(flow.close)
        wait_for(lambda:flow.status()['phase']=='error')
        state=flow.status()
        self.assertEqual((state['saved'],state['last_error']['stage'],state['last_error']['platform_code']),(True,'refresh',40002))
        self.assertEqual(store.load(),(revision,record))
        self.assertIsNone(flow._timer)
        self.open.assert_not_called()
        renew.side_effect=None
        renew.return_value={'access_token':'fixture-current-next','refresh_token':'fixture-renew-next','expires_in':3600}
        flow.dispatch('resume')
        wait_for(lambda:flow.status()['phase']=='connected')
        self.assertIsNone(flow.status()['last_error'])
        self.assertEqual(flow.status()['advertiser_id'],'123')

    def test_one_grant_switches_a_b_a_and_rejects_outdated_selection(self):
        self.discovery.side_effect = lambda *a, **kw: inventory(['123', '345'], blocked=['1000'])
        self.start()
        self.receive()
        self.phase('choose_account')
        self.assertEqual(self.flow.select('123', '')['advertiser_id'], '123')
        self.assertEqual(self.flow.select('345', '123')['advertiser_id'], '345')
        with self.assertRaisesRegex(OAuthError, '已改变'):
            self.flow.select('123', '123')
        with self.assertRaisesRegex(OAuthError, '管理账户'):
            self.flow.select('1000', '345')
        self.assertEqual(self.flow.select('123', '345')['advertiser_id'], '123')
        self.exchange.assert_called_once()
        self.open.assert_called_once()
        self.assertEqual([c.args[1]['advertiser_id'] for c in self.service.dispatch.call_args_list],
                         ['123', '345', '123'])

    def test_failed_switch_preserves_current_account_and_does_not_leak_validation_error(self):
        self.start()
        self.receive()
        self.phase('connected')
        self.discovery.side_effect = lambda *a, **kw: inventory(['123', '345'])
        self.refreshed()
        self.service.dispatch.side_effect = ValueError('fixture-token')
        unchanged = self.flow.select('345', '123')
        self.assertEqual((unchanged['phase'], unchanged['advertiser_id']), ('connected', '123'))
        self.safe(unchanged)
        self.service.disconnect_if_token.assert_not_called()

    def test_partial_discovery_keeps_manager_proof_and_manual_id_requires_permission(self):
        self.discovery.side_effect = lambda *a, **kw: inventory(['123'], blocked=['1000'])
        self.start()
        self.receive()
        self.phase('connected')
        self.discovery.side_effect = ConnectionError('fixture-token')
        result = self.refreshed()
        self.assertFalse(result['accounts_complete'])
        self.assertEqual(result['advertiser_id'], '123')
        self.safe(result)
        with self.assertRaisesRegex(OAuthError, '管理账户'):
            self.flow.select('1000')
        self.assertEqual(self.flow.select('567')['advertiser_id'], '567')
        self.service.dispatch.assert_called_with('connect', {
            'advertiser_id': '567', 'token': 'fixture-token', 'verify_account_access': True})
        self.assertIn('567', [row['id'] for row in self.flow.status()['advertisers']])

    def test_refresh_revocation_detaches_current_account_but_can_select_another(self):
        self.start()
        self.receive()
        self.phase('connected')
        self.discovery.side_effect = lambda *a, **kw: inventory(['567'], blocked=['123'])
        result = self.refreshed()
        self.assertEqual((result['phase'], result['advertiser_id']), ('choose_account', ''))
        self.service.disconnect_if_token.assert_called_once_with('fixture-token')
        self.assertEqual(self.flow.select('567')['phase'], 'connected')

    def test_token_invalid_and_callback_deadlines_have_different_lifetimes(self):
        self.flow._timeout = 10
        self.exchange.return_value['expires_in'] = 7200
        self.start()
        self.receive()
        self.phase('connected')
        self.assertGreater(self.flow.status()['token_expires_at'], time.time() + 7100)
        from qianchuan_authorized_accounts import TokenInvalid
        self.discovery.side_effect = TokenInvalid('fixture-token')
        expired = self.refreshed()
        self.assertEqual(expired['phase'], 'expired')
        self.assertFalse(expired['can_switch'])
        self.assertFalse(self.flow._token)
        self.safe(expired)
        self.service.disconnect_if_token.assert_called_once_with('fixture-token')

    def test_workspace_grant_without_legacy_ids_and_long_string_lifetime(self):
        self.exchange.return_value.update(advertiser_ids=None, expires_in='31536000')
        self.discovery.side_effect=lambda *a, **kw:inventory(['123','456'])
        self.start()
        self.receive()
        self.phase('choose_account')
        self.assertEqual(self.flow._timer.interval, 86400)
        self.assertGreater(self.flow.status()['token_expires_at'], time.time()+31500000)
        self.assertEqual(self.flow.select('456')['advertiser_id'], '456')
        self.safe(self.flow.status())

    def test_missing_token_has_a_specific_safe_reason(self):
        self.exchange.return_value={'advertiser_ids':None, 'extra':'fixture-secret'}
        self.start()
        self.receive()
        self.phase('error')
        self.assertIn('平台未返回访问凭证',self.flow.status()['message'])
        self.safe(self.flow.status())

    def test_validated_manual_connect_replaces_grant_even_if_token_is_the_same(self):
        self.start()
        self.receive()
        self.phase('connected')
        manual = {'advertiser_id': '999', 'token': 'fixture-token'}
        self.service.dispatch.side_effect = ValueError('fixture rejection')
        with self.assertRaises(ValueError):
            self.flow.connect_manual(manual)
        self.assertEqual(self.flow.status()['advertiser_id'], '123')
        self.service.dispatch.side_effect = None
        self.flow.connect_manual(manual)
        self.assertEqual(self.flow.status()['phase'], 'idle')
        self.assertFalse(self.flow._token)
        self.service.disconnect_if_token.assert_not_called()

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_new_process_restores_last_selected_workbench_advertiser_and_forgets(self):
        root = self.enterContext(tempfile.TemporaryDirectory())
        self.flow._store = GrantStore(root)
        self.exchange.return_value.update(advertiser_ids=[123,456], refresh_token='fixture-renewal-key',
                                          expires_in=3600, refresh_token_expires_in=86400)
        self.start()
        self.receive()
        self.phase('choose_account')
        self.assertTrue(self.flow.select('456')['saved'])
        self.flow.close()
        for path in Path(root).iterdir():
            raw=path.read_bytes()
            for value in (b'fixture-secret',b'fixture-token',b'fixture-renewal-key',b'fixture-auth-code',self.nonce.encode()):
                self.assertNotIn(value,raw)
        child = """
import sys,time
from unittest.mock import Mock
from qianchuan_grant_store import GrantStore
from qianchuan_local_oauth import LocalOAuth
from test_qianchuan_local_oauth import inventory,wait_for
service=Mock()
opener=Mock()
flow=LocalOAuth(service,store=GrantStore(sys.argv[1]),opener=opener,
                discovery=lambda token,ids,**kw:inventory(ids))
wait_for(lambda:flow.status()['phase']=='connected')
assert flow.status()['advertiser_id']=='456' and flow.status()['saved']
service.dispatch.assert_called_once_with('connect',{'token':'fixture-token','advertiser_id':'456'})
opener.assert_not_called()
assert flow._listener is None
flow.close()
"""
        source=Path(__file__).resolve().parents[1]/'source'
        env={**os.environ,'PYTHONPATH':os.pathsep.join(map(str,(source,Path(__file__).parent.resolve())))}
        subprocess.run([sys.executable,'-c',child,root],check=True,timeout=10,env=env)
        reopened = LocalOAuth(self.service,store=GrantStore(root),opener=self.open,discovery=self.discovery)
        self.addCleanup(reopened.close)
        wait_for(lambda:reopened.status()['phase']=='connected')
        reopened.dispatch('forget')
        self.assertEqual(reopened.status()['phase'],'idle')
        self.assertIsNone(GrantStore(root).load()[1])

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_expired_access_recovers_after_network_outage_without_requesting_consent(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        grant=oauth._grant({'access_token':'old-private','refresh_token':'r1','expires_in':300},'12','fixture-secret')
        grant.update(expires=time.time()-5,renew_at=time.time()-35,advertiser_id='456')
        store.update(0,grant)
        renew=Mock(side_effect=[OSError('temporary'),{'access_token':'next-private','refresh_token':'r2',
                                                      'expires_in':3600,'refresh_token_expires_in':6000}])
        flow=LocalOAuth(self.service,store=store,opener=self.open,renew=renew,discovery=lambda *a,**kw:inventory([123,456]))
        self.addCleanup(flow.close)
        wait_for(lambda:flow.status()['phase']=='restore_retry')
        self.assertTrue(flow.status()['saved'])
        self.assertEqual(store.load()[1]['refresh_token'],'r1')
        flow.dispatch('resume')
        wait_for(lambda:flow.status()['phase']=='connected')
        self.assertEqual(flow.status()['advertiser_id'],'456')
        self.assertEqual(store.load()[1]['refresh_token'],'r2')
        self.assertNotIn('next-private',str(flow.status()))
        self.assertNotIn('fixture-secret',str(flow.status()))
        self.open.assert_not_called()
        self.service.dispatch.assert_called_once_with('connect',{'advertiser_id':'456','token':'next-private'})

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_concurrent_reopen_rotates_once_and_retry_never_replays_business_requests(self):
        from qianchuan_read import QianchuanReadError
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        record=oauth._grant({'access_token':'fixture-old','refresh_token':'r1','expires_in':600},'12','fixture-secret')
        record.update(renew_at=time.time()-1,advertiser_id='123')
        store.update(0,record)
        entered,release=threading.Event(),threading.Event()
        def provider(*args):
            entered.set()
            self.assertTrue(release.wait(2))
            return {'access_token':'renewed','refresh_token':'r2','expires_in':3600}
        renewal=Mock(side_effect=provider)
        copies=[LocalOAuth(Mock(),store=GrantStore(root),renew=renewal,opener=self.open,
                           discovery=lambda *a,**kw:inventory([123])) for _ in range(2)]
        for value in copies:self.addCleanup(value.close)
        copies[0].status()
        self.assertTrue(entered.wait(2))
        copies[1].status()
        release.set()
        for value in copies:wait_for(lambda:value.status()['phase']=='connected')
        renewal.assert_called_once()
        flow=copies[1]
        flow._service.dispatch.side_effect=QianchuanReadError('fixture rejection',40102)
        flow._renew=Mock(return_value={'access_token':'after-error','refresh_token':'r3','expires_in':3600})
        with self.assertRaises(OAuthError):flow.dispatch_service('publish',{})
        wait_for(lambda:flow.status()['phase']=='connected')
        self.assertEqual([c.args[0] for c in flow._service.dispatch.call_args_list].count('publish'),1)
        self.assertEqual(store.load()[1]['refresh_token'],'r3')
        self.open.assert_not_called()

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_manual_connection_restores_verified_account_and_comparison_scope(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        self.flow._store=store
        self.service.dispatch.return_value={'advertiser_id':'123','compare_ids':['456']}
        self.flow.connect_manual({'advertiser_id':'123','compare_ids':['456'],'token':'manual-private'})
        self.flow.close()
        reopen=LocalOAuth(self.service,store=store,opener=self.open)
        self.addCleanup(reopen.close)
        wait_for(lambda:reopen.status()['phase']=='connected')
        self.service.dispatch.assert_called_with('connect',{'advertiser_id':'123','compare_ids':['456'],'token':'manual-private'})
        self.assertFalse(reopen.status()['can_switch'])
        self.open.assert_not_called()

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_expired_grant_requires_consent_but_doesnt_open_browser_or_fall_through_to_another_account(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        record=oauth._grant({'access_token':'old','expires_in':10},'12','fixture-secret')
        record.update(expires=time.time()-5,advertiser_id='123')
        store.update(0,record)
        flow=LocalOAuth(self.service,store=store,opener=self.open)
        self.addCleanup(flow.close)
        wait_for(lambda:flow.status()['phase']=='expired')
        self.assertFalse(flow.status()['saved'])
        self.assertIsNone(store.load()[1])
        self.service.dispatch.assert_not_called()
        self.open.assert_not_called()

    @unittest.skipUnless(os.name == 'nt', 'Windows user encryption')
    def test_revoked_advertiser_prompts_for_an_authorized_account_without_new_consent(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        store=GrantStore(root)
        record=oauth._grant({'access_token':'valid','expires_in':600},'12','fixture-secret')
        record['advertiser_id']='123'
        store.update(0,record)
        flow=LocalOAuth(self.service,store=store,opener=self.open,discovery=lambda *args,**kw:inventory([456],blocked=['123']))
        self.addCleanup(flow.close)
        wait_for(lambda:flow.status()['phase']=='choose_account')
        self.assertTrue(flow.status()['saved'])
        self.assertFalse(flow.status()['advertiser_id'])
        self.service.dispatch.assert_not_called()
        flow.close()
        flow=LocalOAuth(self.service,store=store,opener=self.open,discovery=lambda *a,**kw:inventory([456]))
        self.addCleanup(flow.close)
        wait_for(lambda:flow.status()['phase']=='choose_account')
        self.service.dispatch.assert_not_called()
        self.assertEqual(flow.select('456')['advertiser_id'],'456')
        self.open.assert_not_called()

    def test_expiry_and_cancellation_detach_only_own_token(self):
        self.exchange.return_value['expires_in'] = .25
        self.start()
        self.receive()
        self.phase('connected')
        self.phase('expired')
        self.service.disconnect_if_token.assert_called_once_with('fixture-token')
        self.exchange.return_value['expires_in'] = 3600
        self.start()
        self.receive()
        self.phase('connected')
        ended = self.flow.cancel()
        self.assertEqual(ended['phase'], 'cancelled')
        self.assertFalse(self.flow._token or self.flow._nonce or self.flow._secret)
        self.assertEqual(self.service.disconnect_if_token.call_args_list,
                         [call('fixture-token'), call('fixture-token')])

    def test_stale_discovery_does_not_connect_after_manual_connection(self):
        reached, resume = threading.Event(), threading.Event()
        def slow(*args, active):
            reached.set()
            resume.wait(3)
            self.assertFalse(active())
            return inventory(['123'])
        self.discovery.side_effect = slow
        self.start()
        self.receive()
        self.assertTrue(reached.wait(1))
        self.flow.connect_manual({'token': 'manual-fixture-token', 'advertiser_id': '999'})
        resume.set()
        self.assertEqual(self.flow.status()['phase'], 'idle')
        self.service.dispatch.assert_called_once_with('connect', {'token': 'manual-fixture-token',
                                                                  'advertiser_id': '999'})

    def test_stop_initial_discovery_keeps_grant_for_manual_validation_before_old_http_returns(self):
        reached, resume = threading.Event(), threading.Event()
        threads = []
        def slow(*args, active):
            threads.append(threading.current_thread())
            reached.set()
            resume.wait(3)
            return inventory(['123'])
        self.discovery.side_effect = slow
        self.exchange.return_value['expires_in'] = 6800
        self.start(advertiser_id='123')
        self.receive()
        self.assertTrue(reached.wait(1))
        try:
            stopped = self.flow.dispatch('stop_refresh')
            self.assertEqual(stopped['phase'], 'choose_account')
            self.assertFalse(stopped['refreshing'] or stopped['accounts_complete'])
            self.assertGreater(stopped['token_expires_at'], time.time() + 6700)
            self.assertTrue(stopped['can_switch'] and stopped['can_refresh'])
            manually = self.flow.select('456')
            self.assertEqual(manually['advertiser_id'], '456')
            self.service.dispatch.assert_called_once_with('connect', {
                'token':'fixture-token', 'advertiser_id':'456', 'verify_account_access':True})
        finally:
            resume.set()
            threads[0].join(2)
        self.assertEqual(self.flow.status()['advertiser_id'], '456')
        self.assertEqual(len(self.service.dispatch.call_args_list), 1)

    def test_stop_refresh_then_new_scan_ignores_stale_error_and_preserves_active(self):
        from qianchuan_authorized_accounts import TokenInvalid
        reached, resume = threading.Event(), threading.Event()
        threads = []
        self.start()
        self.receive()
        self.phase('connected')
        def old(*args, active):
            threads.append(threading.current_thread())
            reached.set()
            resume.wait(3)
            raise TokenInvalid('旧请求返回')
        self.discovery.side_effect = old
        state = self.flow.dispatch('refresh')
        self.assertTrue(state['refreshing'])
        self.assertTrue(reached.wait(1))
        try:
            stopped = self.flow.dispatch('stop_refresh')
            self.assertEqual(stopped['advertiser_id'], '123')
            self.assertEqual([r['id'] for r in stopped['advertisers']], ['123'])
            self.assertFalse(stopped['accounts_complete'])
            self.discovery.side_effect = lambda *args, **kw: inventory(['123', '456'])
            self.assertTrue(self.refreshed()['accounts_complete'])
        finally:
            resume.set()
            threads[0].join(2)
        self.assertEqual(self.flow.status()['phase'], 'connected')
        self.assertEqual([r['id'] for r in self.flow.status()['advertisers']], ['123', '456'])
        self.service.disconnect_if_token.assert_not_called()

    def test_business_call_drops_only_an_explicitly_invalid_access_token(self):
        from qianchuan_read import QianchuanReadError
        self.start()
        self.receive()
        self.phase('connected')
        for code in (40002, 40100, 40103, 40107, None):
            self.service.dispatch.side_effect = QianchuanReadError('模拟业务错误', code)
            with self.assertRaises(QianchuanReadError):
                self.flow.dispatch_service('scan', {})
            self.assertEqual(self.flow.status()['advertiser_id'], '123')
        self.service.dispatch.side_effect = QianchuanReadError('模拟过期', 40102)
        with self.assertRaisesRegex(OAuthError, '失效'):
            self.flow.dispatch_service('scan', {})
        self.assertEqual(self.flow.status()['phase'], 'expired')
        self.service.disconnect_if_token.assert_called_once_with('fixture-token')

    def test_invalid_response_from_old_business_call_does_not_clear_new_manual_connection(self):
        from qianchuan_read import QianchuanReadError
        self.start()
        self.receive()
        self.phase('connected')
        entered, release = threading.Event(), threading.Event()
        def operation(action, data):
            if action == 'scan':
                entered.set()
                release.wait(2)
                raise QianchuanReadError('模拟旧授权过期', 40104)
            return {'advertiser_id': data['advertiser_id']}
        self.service.dispatch.side_effect = operation
        errors = []
        def scan():
            try:
                self.flow.dispatch_service('scan', {})
            except Exception as error:
                errors.append(error)
        worker = threading.Thread(target=scan)
        worker.start()
        try:
            self.assertTrue(entered.wait(1))
            self.assertEqual(self.flow.dispatch_service('connect', {
                'advertiser_id': '456', 'token': 'fixture-token'})['advertiser_id'], '456')
        finally:
            release.set()
            worker.join(2)
        self.assertIsInstance(errors[0], QianchuanReadError)
        self.assertEqual(self.flow.status()['phase'], 'idle')
        self.service.disconnect_if_token.assert_not_called()

    def test_cancel_ignores_late_token(self):
        started, release, finished = (threading.Event() for _ in range(3))
        def wait_token(*_):
            started.set()
            release.wait(3)
            finished.set()
            return {'access_token': 'fixture-token', 'advertiser_ids': [123]}
        self.exchange.side_effect = wait_token
        self.start()
        self.receive()
        self.assertTrue(started.wait(1))
        self.assertEqual(self.flow.cancel()['phase'], 'cancelled')
        release.set()
        self.assertTrue(finished.wait(1))
        self.assertEqual(self.flow.status()['phase'], 'cancelled')
        self.service.dispatch.assert_not_called()

    def test_no_browser_or_listener_on_invalid_link(self):
        links = ['http://open.oceanengine.com/audit/oauth.html', 'https://unrelated.example/audit/oauth.html',
                 'https://open.oceanengine.com/audit/oauth.html?app_id=33',
                 'https://open.oceanengine.com/audit/oauth.html?redirect_uri=https%3A%2F%2Fexample.org',
                 'https://ad.oceanengine.com/openapi/audit/oauth.html?scope=a&scope=b']
        for link in links:
            with self.subTest(link=link), self.assertRaises(OAuthError):
                self.flow.start({**self.data, 'authorization_url': link})
        self.open.assert_not_called()
        self.assertIsNone(self.flow._listener)

    def test_precise_qianchuan_authorization_variants_are_accepted(self):
        endpoints = ['https://qianchuan.jinritemai.com/openapi/qc/audit/oauth.html',
                     'https://open.oceanengine.com/qc/audit/oauth.html',
                     'https://ad.oceanengine.com/openapi/qc/audit/oauth.html',
                     'https://open.oceanengine.com/audit/oauth.html',
                     'https://ad.oceanengine.com/openapi/audit/oauth.html']
        query = urlencode({'app_id': '12', 'redirect_uri': REDIRECT_URI, 'state': 'console-example',
                           'scope': '[100, 200]', 'material_auth': '1', 'account_role': 'fixture-role'})
        for endpoint in endpoints:
            with self.subTest(endpoint=endpoint):
                self.start(authorization_url=' ' + endpoint + '?' + query + ' ')
                self.assertEqual(self.url.partition('?')[0], endpoint)
                self.assertEqual(self.fields['scope'], ['[100, 200]'])
                self.assertEqual(self.fields['material_auth'], ['1'])
                self.assertEqual(self.fields['account_role'], ['fixture-role'])
                self.assertEqual(self.fields['redirect_uri'], [REDIRECT_URI])
                self.assertNotEqual(self.nonce, 'console-example')
                self.flow.cancel()

    def test_clearing_dashboard_address_starts_the_expected_qianchuan_flow(self):
        with self.assertRaisesRegex(OAuthError, '千川投放后台地址.*清空'):
            self.flow.start({**self.data, 'authorization_url':
                             'https://qianchuan.jinritemai.com/overall-prom?aavid=123'})
        self.open.assert_not_called()
        self.assertIsNone(self.flow._listener)
        self.start(authorization_url='   ')
        self.assertEqual(urlsplit(self.url).path, '/openapi/qc/audit/oauth.html')
        self.receive()
        self.phase('connected')

    def test_qianchuan_lookalikes_and_callback_are_not_authorization_pages(self):
        host = 'qianchuan.jinritemai.com'
        path = '/openapi/qc/audit/oauth.html'
        links = ['https://' + host + '.example' + path, 'https://user@' + host + path,
                 'https://' + host + ':8080' + path, 'http://' + host + path,
                 'https://' + host + path + '#fragment',
                 'https://' + host + path + '/extra', 'https://open.oceanengine.com/labels/12']
        for url in links:
            with self.subTest(url=url), self.assertRaisesRegex(OAuthError, '无法识别'):
                self.flow.start({**self.data, 'authorization_url': url + '?s=fixture-secret'})
        with self.assertRaisesRegex(OAuthError, '回调设置'):
            self.flow.start({**self.data, 'authorization_url': REDIRECT_URI})
        self.open.assert_not_called()
        self.exchange.assert_not_called()
        self.assertIsNone(self.flow._listener)

    def test_timeout_and_denial_allow_a_new_attempt(self):
        self.flow._timeout = .15
        self.start()
        old = self.nonce
        self.phase('expired')
        self.flow._timeout = 4
        self.start()
        self.assertNotEqual(old, self.nonce)
        self.assertEqual(self.request(urlencode({'state': old, 'auth_code': 'fixture-auth-code'}))[0], 400)
        self.assertEqual(self.request(urlencode({'state': self.nonce, 'error': 'access_denied'}))[0], 200)
        self.phase('cancelled')
        self.exchange.assert_not_called()

    def test_busy_and_browser_failure_do_not_leave_waiting_attempt(self):
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            sock.listen()
            with patch.object(oauth, '_ADDRESS', sock.getsockname()):
                state = self.flow.start(self.data)
            self.assertEqual(state['phase'], 'error')
            self.assertIn('17645', state['message'])
            self.open.assert_not_called()
        self.open.return_value = False
        self.assertEqual(self.flow.start(self.data)['phase'], 'error')
        self.assertIsNone(self.flow._listener)

    def test_missing_tls_file_stops_before_browser_and_keeps_existing_connection(self):
        self.start()
        self.receive()
        self.phase('connected')
        with patch.object(oauth.http.client, 'HTTPSConnection', side_effect=FileNotFoundError('fixture-secret')):
            with self.assertRaisesRegex(OAuthError, '修复工具箱安装包') as caught:
                self.flow.start(self.data)
        self.assertNotIn('fixture-secret', str(caught.exception))
        self.assertIsNone(self.flow._listener)
        self.assertEqual(self.flow.status()['phase'], 'connected')
        self.open.assert_called_once()
        self.service.disconnect_if_token.assert_not_called()

    def test_session_reaches_normal_qianchuan_service_without_persisting_credentials(self):
        from qianchuan_service import QianchuanService
        with tempfile.TemporaryDirectory() as tmp:
            reader = Mock()
            service = QianchuanService(Path(tmp), reader=reader)
            self.flow.close()
            self.flow = LocalOAuth(service, opener=self.open, exchange=self.exchange, discovery=self.discovery)
            self.addCleanup(self.flow.close)
            self.start()
            self.receive()
            self.phase('connected')
            self.assertTrue(service.dispatch('status', {})['connected'])
            self.assertEqual(service.primary, '123')
            reader.assert_called_once_with('fixture-token', '123')
            reader.return_value.validate.assert_called_once_with()
            for file in Path(tmp).iterdir():
                for private in ('fixture-token', 'fixture-secret', 'fixture-auth-code', self.nonce):
                    self.assertNotIn(private.encode(), file.read_bytes())

    def test_replayed_request_during_exchange_and_old_attempt_after_restart(self):
        self.start()
        old_nonce, old_serial = self.nonce, self.flow._serial
        old_fields = {'state': old_nonce, 'auth_code': 'fixture-auth-code'}
        blocked = threading.Event()
        self.addCleanup(blocked.set)
        def fake_exchange(*_):
            blocked.wait(3)
            return {'access_token': 'fixture-token', 'advertiser_ids': [123]}
        self.exchange.side_effect = fake_exchange
        self.receive()
        self.assertEqual(self.flow._accept(old_serial, old_fields)[0], 400)
        self.assertEqual(self.flow.cancel()['phase'], 'cancelled')
        self.start()
        self.assertEqual(self.flow._accept(old_serial, old_fields)[0], 400)
        self.assertNotEqual(old_nonce, self.nonce)
        self.assertEqual(self.flow.status()['phase'], 'waiting')
        blocked.set()
        self.exchange.assert_called_once()
        self.service.dispatch.assert_not_called()


class TransportTest(unittest.TestCase):
    def test_oauth_error_categories_have_distinct_actions_without_expiring_grant(self):
        for status,code,category,hint in (
                (200,40100,'rate_limit','限流'),
                (200,40002,'permission','千川授权权限'),
                (403,None,'forbidden','IP 白名单'),
                (402,None,'quota','额度'),
                (400,None,'invalid_input','必填项'),
                (503,None,'service','稍后重试')):
            with self.subTest(category=category):
                error=oauth._token_failure('refresh',{'code':code},status,[])
                self.assertEqual(error.detail['category'],category)
                self.assertIn(hint,error.detail['action'])
                self.assertNotIsInstance(error,oauth.GrantExpired)

    @patch.object(oauth.http.client,'HTTPSConnection')
    def test_provider_error_fields_are_classified_even_on_non_200_and_never_echo_private_values(self, connection):
        response=connection.return_value.getresponse.return_value
        rid='FAB01234' * 8
        secret='abcdef1234567890abcdef1234567890'
        for status,code,reason,category,expected_rid in (
                (403,40002,'operation denied','permission',rid),
                (200,40002,'App Secret is incorrect: '+secret,'app_credentials',rid),
                (200,40002,'auth_code already used: fixture-code','authorization_code',rid),
                (200,40002,'redirect_uri不一致：内部数据','redirect_uri',rid),
                (200,40002,'当前IP不在白名单','ip_allowlist',rid),
                (503,50000,'refresh_token expired: fixture-code','service',rid),
                (200,40002,'no permission: '+secret,'permission','')):
            with self.subTest(category=category,status=status,expected_rid=expected_rid):
                response.status=status
                response.read.return_value=json.dumps(dict(code=code,message=reason,request_id=rid if expected_rid else secret,
                                                           data={'access_token':'fixture-token'})).encode()
                with self.assertRaises(OAuthError) as caught:
                    exchange_token('12',secret,'fixture-code')
                detail=caught.exception.detail
                self.assertEqual((detail['stage'],detail['category'],detail['platform_code'],detail['http_status'],detail['request_id']),
                                 ('exchange',category,code,status,expected_rid))
                for private in (secret,'fixture-code','fixture-token','内部数据'):
                    self.assertNotIn(private,str(detail)+str(caught.exception))
        for status,code,reason,category in ((503,40002,'refresh_token expired','service'),(200,40002,'refresh_token 请求被拒，app_secret无效','app_credentials')):
            response.status=status
            response.read.return_value=json.dumps(dict(code=code,message=reason)).encode()
            with self.assertRaises(OAuthError) as caught:
                oauth.refresh_access_token('12',secret,'fixture-renew')
            self.assertEqual(caught.exception.detail['category'],category)
            self.assertNotIsInstance(caught.exception,oauth.GrantExpired)

    def test_local_check_initializes_real_tls_without_network(self):
        with patch.object(oauth.http.client.HTTPSConnection, 'connect', side_effect=AssertionError('network')):
            oauth.check_authorization_transport()

    @patch.object(oauth.http.client, 'HTTPSConnection')
    def test_transport_and_invalid_response_explain_recovery_for_each_stage(self, new_connection):
        conn = new_connection.return_value
        response = conn.getresponse.return_value
        response.status = 200
        response.read.return_value = b'invalid'
        for send, hint in ((exchange_token, '重新发起授权'),
                           (oauth.refresh_access_token, '工具箱会自动重试，请检查网络')):
            for failure in (TimeoutError(), oauth.ssl.SSLCertVerificationError(), None):
                with self.subTest(stage=send.__name__, failure=type(failure).__name__):
                    conn.reset_mock()
                    conn.request.side_effect = failure
                    with self.assertRaisesRegex(OAuthError, hint) as caught:
                        send('12', 'fixture-secret', 'fixture-code')
                    self.assertFalse(caught.exception.detail)
                    if send is oauth.refresh_access_token:
                        self.assertNotIn('重新发起授权', str(caught.exception))
                    conn.request.assert_called_once()
                    conn.close.assert_called_once()

    @patch.object(oauth.http.client, 'HTTPSConnection')
    def test_constructor_and_certificate_failures_identify_the_stage(self, new_connection):
        new_connection.side_effect = FileNotFoundError('fixture-secret')
        with self.assertRaisesRegex(OAuthError, '缺少.*证书文件') as missing:
            exchange_token('12', 'fixture-secret', 'fixture-code')
        self.assertNotIn('fixture-secret', str(missing.exception))
        new_connection.side_effect = None
        conn = new_connection.return_value
        conn.request.side_effect = oauth.ssl.SSLCertVerificationError('fixture-secret')
        with self.assertRaisesRegex(OAuthError, '无法验证巨量开放平台') as cert:
            exchange_token('12', 'fixture-secret', 'fixture-code')
        self.assertNotIn('fixture-secret', str(cert.exception))
        conn.close.assert_called_once()

    @patch.object(oauth.http.client, 'HTTPSConnection')
    def test_official_transport_contract(self, new_connection):
        conn = new_connection.return_value
        response = conn.getresponse.return_value
        response.status = 200
        response.read.return_value = json.dumps({'code': 0, 'data': {
            'access_token': 'fixture-token', 'advertiser_ids': [123], 'refresh_token': 'fixture-refresh',
            'refresh_token_expires_in': 7200, 'extra_private_field': 'ignored'}}).encode()
        self.assertEqual(exchange_token('12', 'fixture-secret', 'fixture-code'),
                         {'access_token': 'fixture-token', 'advertiser_ids': [123],
                          'refresh_token': 'fixture-refresh','refresh_token_expires_in': 7200})
        new_connection.assert_called_once_with('api.oceanengine.com', timeout=15)
        args, kwargs = conn.request.call_args
        self.assertEqual(args, ('POST', '/open_api/oauth2/access_token/'))
        self.assertEqual(json.loads(kwargs['body']), {'app_id': 12, 'secret': 'fixture-secret', 'auth_code': 'fixture-code'})
        self.assertEqual(kwargs['headers']['Content-Type'], 'application/json')
        conn.close.assert_called_once()

    @patch.object(oauth.http.client, 'HTTPSConnection')
    def test_refresh_transport_and_explicit_revocation(self, connect):
        conn = connect.return_value
        response = conn.getresponse.return_value
        response.status = 200
        response.read.return_value = b'{"code":0,"data":{"access_token":"new","refresh_token":"next","expires_in":3600}}'
        self.assertEqual(oauth.refresh_access_token('12','application-secret','sample')['refresh_token'], 'next')
        args, kwargs = conn.request.call_args
        self.assertEqual(args, ('POST','/open_api/oauth2/refresh_token/'))
        self.assertEqual(json.loads(kwargs['body']), {'app_id':12,'secret':'application-secret','refresh_token':'sample'})
        response.read.return_value = b'{"code":40105,"message":"refresh_token expired: sensitive-fixture"}'
        with self.assertRaises(oauth.GrantExpired) as caught:
            oauth.refresh_access_token('12','application-secret','sample')
        self.assertNotIn('sensitive-fixture', str(caught.exception))

    @patch.object(oauth.http.client, 'HTTPSConnection')
    def test_redirect_and_platform_errors_are_sanitized(self, new_connection):
        conn = new_connection.return_value
        response = conn.getresponse.return_value
        for status, body in [(302, b'untrusted'), (200, b'{"code": 110, "message":"fixture-secret"}'),
                             (200, b'{"data":{"access_token":"fixture-secret"}}'), (200, b'invalid')]:
            response.status = status
            response.read.return_value = body
            with self.assertRaises(OAuthError) as exc:
                exchange_token('12', 'fixture-secret', 'fixture-code')
            self.assertNotIn('fixture-secret', str(exc.exception))
        self.assertEqual(conn.request.call_count, 4)


if __name__ == '__main__':
    unittest.main()
