"""The same desktop bridge used by WebView2, with only Douyin's responses replaced."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch
from urllib.error import HTTPError

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
import uid_lookup
from desktop import AppApi


PROFILE = 'MS4wLjABAAAAfixtureowner12345678'
OTHER = 'MS4wLjABAAAAanotherowner123456'
HANDLE = 'fixture.store'
UID = '98765432101234567890'


class UidLookupTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.api = AppApi(data_root=root.name)
        self.user = {'sec_uid': PROFILE, 'unique_id': HANDLE, 'nickname': '样例店',
                     'card_entries': [{'goto_url': f'sslocal://goods/shop?uid={UID}&sec_uid={PROFILE}'}]}

    def test_handle_is_confirmed_and_long_uid_remains_text(self):
        with patch('uid_lookup.get_user', return_value=self.user) as get_user:
            result = self.api.query_uid('@' + HANDLE)
        self.assertEqual(get_user.call_args_list, [call('unique_id', HANDLE), call('sec_uid', PROFILE)])
        self.assertEqual((result['uid'], result['nickname'], result['douyin_id']), (UID, '样例店', HANDLE))
        self.assertEqual(self.api.history(), [])
        self.assertNotIn(HANDLE, json.dumps(self.api.bootstrap()['session']))

    def test_shared_profile_uses_owner_not_sharer(self):
        with patch('uid_lookup.get_user', return_value=self.user) as get_user:
            result = self.api.query_uid(f'在抖音，查看主页 https://www.douyin.com/user/{PROFILE}?uid=42&sec_uid={OTHER} 。')
        get_user.assert_called_once_with('sec_uid', PROFILE)
        self.assertEqual(result['uid'], UID)

    def test_short_share_resolves_to_owner(self):
        final_url = f'https://www.iesdouyin.com/share/user/{PROFILE}/'
        with patch('uid_lookup.fetch', return_value=('', final_url)) as fetch:
            self.assertEqual(uid_lookup.parse_input('我的主页 https://v.douyin.com/example/ 复制打开'), ('sec_uid', PROFILE))
            fetch.assert_called_once_with('https://v.douyin.com/example/')

    def test_direct_uid_and_missing_uid_are_distinct(self):
        for fields, expected in [({'uid': UID}, UID), ({'short_id': '12345'}, '')]:
            user = dict(self.user, **fields, card_entries=[])
            with self.subTest(fields=fields), patch('uid_lookup.get_user', return_value=user):
                result = self.api.query_uid(PROFILE)
                self.assertEqual(result['uid'], expected)
                self.assertEqual(result['status'], 'success' if expected else 'uid_unavailable')

    def test_ignore_other_store_and_reject_conflicting_ids(self):
        card = {'goto_url': f'sslocal://goods/shop?uid={UID}&sec_uid={OTHER}'}
        with patch('uid_lookup.get_user', return_value=dict(self.user, card_entries=[card])):
            self.assertEqual(self.api.query_uid(PROFILE)['status'], 'uid_unavailable')
        with patch('uid_lookup.get_user', return_value=dict(self.user, uid='123456')):
            self.assertEqual(self.api.query_uid(PROFILE)['code'], 'identity_conflict')

    def test_stop_if_handle_or_profile_changed(self):
        for second in [dict(self.user, unique_id='different'), dict(self.user, sec_uid=OTHER)]:
            with self.subTest(second=second), patch('uid_lookup.get_user', side_effect=[self.user, second]):
                self.assertEqual(self.api.query_uid(HANDLE)['code'], 'identity_mismatch')
        with patch('uid_lookup.get_user', return_value=self.user):
            self.assertEqual(self.api.query_uid('not.this.handle')['code'], 'identity_mismatch')
            self.assertEqual(self.api.query_uid(OTHER)['code'], 'identity_mismatch')

    def test_legacy_handle_must_match_both_records(self):
        user = dict(self.user, unique_id='', short_id='123456')
        with patch('uid_lookup.get_user', return_value=user):
            self.assertEqual(self.api.query_uid('抖音号：123456')['uid'], UID)
        with patch('uid_lookup.get_user', side_effect=[user, dict(user, short_id='654321')]):
            self.assertEqual(self.api.query_uid('123456')['code'], 'identity_mismatch')
        with patch('uid_lookup.get_user', return_value=dict(self.user, short_id='0')):
            self.assertEqual(self.api.query_uid('0')['code'], 'identity_mismatch')

    def test_invalid_inputs_do_not_make_a_request(self):
        with patch('uid_lookup.fetch') as fetch:
            for value in [None, '', '字' * 4097, '某个昵称', 'https://www.douyin.com/video/123',
                          'http://www.douyin.com/', 'https://example.org/user/' + PROFILE]:
                with self.subTest(value=str(value)[:40]):
                    self.assertIn('error', self.api.query_uid(value))
            fetch.assert_not_called()

    def test_restriction_or_network_failure_has_a_readable_reason(self):
        with patch('uid_lookup.fetch', return_value=('<html>认证</html>', uid_lookup.API)):
            self.assertEqual(self.api.query_uid(HANDLE)['code'], 'platform_limited')
        for failure, code in [(HTTPError(uid_lookup.API, 429, '', {}, None), 'platform_limited'),
                              (TimeoutError(), 'network_error')]:
            with self.subTest(code=code), patch('urllib.request.build_opener') as opener:
                opener.return_value.open.side_effect = failure
                self.assertEqual(self.api.query_uid(HANDLE)['code'], code)

    def test_no_uid_copy_or_image_action_for_invalid_values(self):
        for value in ['', '000', '123４', 123, '<html>', '1' * 26]:
            self.assertIn('error', self.api.copy_uid(value))
        self.assertIn('error', self.api.start_export('uid', {}, ''))
        self.assertIn('error', self.api.preview(None, 'uid', {}))
        self.assertIn('error', self.api.save_template('uid', {}))
