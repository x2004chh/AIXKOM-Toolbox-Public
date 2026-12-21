"""Exercise the desktop bridge and link a single simulated workspace to two advertisers."""
import http.client
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlencode, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from desktop import AppApi
from qianchuan_authorized_accounts import discover
from qianchuan_local_oauth import LocalOAuth
from qianchuan_read import QianchuanRead


class WorkspaceBridgeTest(unittest.TestCase):
    def test_one_authorization_switches_between_business_accounts(self):
        root_id, account_a, account_b = '9100000000000001', '9200000000000001', '9200000000000002'
        fixtures = {
            '/open_api/oauth2/advertiser/get/': {'list': [
                {'advertiser_id': int(root_id), 'advertiser_name': '测试工作台',
                 'account_role': 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN', 'is_valid': True},
            ]},
            '/open_api/v3.0/ebp/advertiser_all/list/': {'accounts': [
                {'account_id': int(account_a), 'name': '测试户 A', 'account_type':'QIANCHUAN'},
                {'account_id': int(account_b), 'name': '测试户 B', 'account_type':'QIANCHUAN'},
            ]},
        }
        def lookup(path, params, token):
            self.assertEqual(token, 'offline-token')
            if 'ebp/' in path:
                self.assertEqual(str(params['enterprise_organization_id']), root_id)
                self.assertEqual(params['query_type'], 'TRAVERSE')
            return fixtures[path]

        def reader(token, aid):
            self.assertIn(aid, (account_a, account_b))
            client = QianchuanRead(token, aid)
            client.request = Mock(return_value={'list': [{'advertiser_id': int(aid)}]})
            return client

        opener = Mock(return_value=True)
        exchange = Mock(return_value={'access_token': 'offline-token', 'expires_in': 3600})
        with tempfile.TemporaryDirectory() as tmp, patch('qianchuan_local_oauth._ADDRESS', ('127.0.0.1', 0)):
            app = AppApi(data_root=Path(tmp))
            app._qianchuan.reader = reader
            grant = LocalOAuth(app._qianchuan, opener=opener, exchange=exchange,
                               discovery=lambda *a, **kw: discover(*a, request=lookup, **kw))
            app._local_oauth = grant
            self.addCleanup(grant.close)
            oauth = app.qianchuan_local_oauth
            start = oauth('start', {'app_id': '12', 'app_secret': 'offline-secret'})
            self.assertEqual(start['data']['phase'], 'waiting')
            state = parse_qs(urlsplit(opener.call_args.args[0]).query)['state'][0]
            conn = http.client.HTTPConnection(*grant._listener.socket.getsockname(), timeout=3)
            try:
                conn.request('GET', '/oauth/qianchuan/callback?' + urlencode({'state':state, 'auth_code':'offline-code'}),
                             headers={'Host':'127.0.0.1:17645'})
                self.assertEqual(conn.getresponse().status, 200)
            finally:
                conn.close()
            end = time.monotonic() + 3
            while time.monotonic() < end:
                status = oauth('status')['data']
                if status['phase'] == 'choose_account':
                    break
                time.sleep(.01)
            self.assertEqual({item['id'] for item in status['advertisers']}, {account_a, account_b})
            for aid in (account_a, account_b, account_a):
                self.assertTrue(oauth('select', {'advertiser_id':aid})['ok'])
                self.assertEqual(app.qianchuan('status')['data']['advertiser_id'], aid)
            self.assertFalse(oauth('select', {'advertiser_id':root_id})['ok'])
            self.assertEqual(app.qianchuan('status')['data']['advertiser_id'], account_a)
            self.assertFalse(app.qianchuan('save_template', {'expected_advertiser_id':account_b})['ok'])
            self.assertTrue(app.qianchuan('connect', {'advertiser_id':account_b, 'token':'manual-token'})['ok'])
            self.assertFalse(oauth('status')['data']['can_switch'])
            self.assertEqual(app.qianchuan('status')['data']['advertiser_id'], account_b)
            opener.assert_called_once()
            exchange.assert_called_once()
