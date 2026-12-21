"""Offline Ocean Engine account-discovery contracts. No request uses live credentials."""
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
import qianchuan_authorized_accounts as aa


def root(account_id, role, **extra):
    return {'account_id': account_id, 'account_role': role, 'is_valid': True, **extra}


def page(field, rows, number=1, pages=1, total=None, **extra):
    return {field: rows, 'page_info': {'page': number, 'page_size': 100,
            'total_page': pages, 'total_number': len(rows) if total is None else total}, **extra}


class AccountDiscoveryTests(unittest.TestCase):
    def scan(self, roots, handler=None, seeds=(), active=None):
        def request(path, params, token):
            self.assertEqual(token, 'fixture')
            if path == aa._ROOTS:
                self.assertEqual(params, {'access_token': 'fixture'})
                return {'list': roots}
            self.assertIsNotNone(handler, path)
            return handler(path, params)
        return aa.discover('fixture', seeds, request=request, active=active)

    def test_distinguishes_roots_direct_accounts_revoked_and_untyped_seeds(self):
        entries = [root(100, 'ADVERTISER', account_name='直投'), root(101, 'ADVERTISER', is_valid=False),
                   root(102, 'PLATFORM_ROLE_AWEME')]
        found = self.scan(entries, seeds=[100, 101, 102, 103])
        self.assertEqual(found['advertisers'], [{'id': '100', 'workspace_ids': [], 'name': '直投', 'source': 'direct'}])
        self.assertEqual(found['blocked_ids'], ['101', '102'])
        self.assertTrue(found['complete'])
        empty = self.scan([], seeds=[103])
        self.assertFalse(empty['complete'])
        self.assertEqual(empty['advertisers'], [])

    def test_standard_v3_two_pages_and_enterprise_full_cursor_union(self):
        roots = [root(210, 'CUSTOMER_ADMIN'), root(211, 'PLATFORM_ROLE_ENTERPRISE_BP_OPERATOR')]
        calls = []
        def handler(path, params):
            calls.append((path, dict(params)))
            if path == aa._STANDARD_V3:
                self.assertEqual(params['account_id'], '210')
                self.assertEqual(params['filter'], {'account_type': 'QIANCHUAN'})
                n = params['page']
                return page('accounts', [{'account_id': 500+n, 'account_name': '店'+str(n),
                                          'account_type': 'QIANCHUAN'}], n, 2, 2)
            self.assertEqual(path, aa._EBP)
            self.assertEqual(params['enterprise_organization_id'], '211')
            self.assertEqual(params['query_type'], 'TRAVERSE')
            self.assertEqual(params['account_type'], 'QIANCHUAN')
            if 'cursor' not in params:
                return {'accounts': [{'account_id': 501, 'name': '店1'}], 'cursor': 'opaque-next'}
            self.assertEqual(params['cursor'], 'opaque-next')
            return {'accounts': [{'account_id': 503, 'name': '子团队店'}], 'cursor': ''}
        found = self.scan(roots, handler)
        self.assertTrue(found['complete'])
        self.assertEqual(len(calls), 4)
        self.assertEqual([(x['id'], x['workspace_ids']) for x in found['advertisers']],
                         [('501', ['210', '211']), ('502', ['210']), ('503', ['211'])])

    def test_legacy_standard_is_filtered_and_paged(self):
        def handler(path, params):
            if path == aa._STANDARD_V3:
                raise aa.AccountReadError('缺少新版权限', 40002)
            self.assertEqual(path, aa._STANDARD)
            self.assertEqual(params, {'cc_account_id': '21', 'account_source': 'QIANCHUAN', 'page': 1, 'page_size': 100})
            return page('list', [{'advertiser_id': 31, 'advertiser_type': 'QIANCHUAN', 'advertiser_name': '原账户'}])
        found = self.scan([root(21, 'CUSTOMER_OPERATOR')], handler)
        self.assertEqual(found['advertisers'][0]['name'], '原账户')
        self.assertTrue(found['complete'])

    def test_ebp_fallback_reads_root_before_tree_and_returns_siblings_on_error(self):
        visited = []
        def handler(path, params):
            team = params['enterprise_organization_id']
            if path == aa._EBP:
                raise aa.AccountReadError('未开通遍历权限', 40002)
            if path == aa._TREE:
                self.assertIn('200', visited)
                return {'sub_team': [{'team_id': 201, 'sub_team': [{'team_id': 202}]}, {'team_id': 203}]}
            self.assertEqual(path, aa._TEAM)
            visited.append(team)
            if team == '201':
                raise aa.AccountReadError('团队权限不足', 40002)
            return page('account_list', [{'account_id': int(team)+500, 'account_name': team}])
        found = self.scan([root(200, 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN')], handler)
        self.assertEqual(set(visited), {'200', '201', '202', '203'})
        self.assertEqual({i['id'] for i in found['advertisers']}, {'700','702','703'})
        self.assertFalse(found['complete'])
        self.assertIn('201', found['message'])

    def test_unavailable_tree_preserves_direct_members_and_reports_partial(self):
        def handler(path, params):
            if path == aa._TEAM:
                return page('account_list', [{'account_id': 301}])
            raise aa.AccountReadError('接口暂不可用', 40002)
        found = self.scan([root(300, 'PLATFORM_ROLE_ENTERPRISE_BP_OPERATOR')], handler)
        self.assertEqual([x['id'] for x in found['advertisers']], ['301'])
        self.assertFalse(found['complete'])
        self.assertIn('下级团队', found['message'])

    def test_revoked_duplicate_root_never_expanded(self):
        found = self.scan([root(20, 'CUSTOMER_ADMIN'), root(20, 'CUSTOMER_ADMIN', is_valid=False)])
        self.assertEqual(found['workspaces'], [])
        self.assertEqual(found['blocked_ids'], ['20'])
        self.assertEqual(found['advertisers'], [])

    def test_changed_membership_across_fallback_is_partial(self):
        def handler(path, params):
            if path == aa._EBP:
                if 'cursor' in params:
                    return {'accounts': [], 'cursor': 'same'}
                return {'accounts': [{'account_id': 301, 'name': '前批次'}], 'cursor': 'same'}
            if path == aa._TREE:
                return {'sub_team': []}
            return page('account_list', [{'account_id': 302}])
        result = self.scan([root(300, 'PLATFORM_ROLE_ENTERPRISE_BP_OPERATOR')], handler)
        self.assertEqual({x['id'] for x in result['advertisers']}, {'301','302'})
        self.assertFalse(result['complete'])

    def test_online_cap_keeps_verified_ids_and_marks_scope_partial(self):
        def handler(path, params):
            self.assertEqual(path, aa._STANDARD_V3, '到在线上限后不能再次全量读取')
            first_id = 1000 + (params['page']-1)*100
            return page('accounts', [{'account_id': id_} for id_ in range(first_id, first_id+100)],
                        params['page'], 101, 10001)
        result = self.scan([root(42, 'CUSTOMER_OPERATOR')], handler)
        self.assertFalse(result['complete'])
        self.assertEqual(len(result['advertisers']), 10000)

    def test_perpetually_growing_cursor_stops_once_without_replaying_other_routes(self):
        paths = []
        def handler(path, params):
            paths.append(path)
            self.assertEqual(path, aa._EBP)
            return {'accounts': [{'account_id': 600+len(paths)}], 'cursor': str(len(paths))}
        with patch.object(aa, '_MAX_REQUESTS', 4):
            result = self.scan([root(30, 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN'), root(31, 'CUSTOMER_ADMIN')], handler)
        self.assertEqual(len(paths), 3)  # The OAuth-root listing also counts.
        self.assertFalse(result['complete'])
        self.assertIn('4 次', result['message'])
        self.assertEqual([i['id'] for i in result['advertisers']], ['601','602','603'])

    def test_row_limits_apply_within_a_single_response_and_keep_prior_rows(self):
        def handler(path, params):
            self.assertEqual(path, aa._EBP)
            return {'accounts': [{'account_id': 600+n} for n in range(5)]}
        with patch.object(aa, '_MAX_ACCOUNTS', 2):
            result = self.scan([root(30, 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN')], handler)
        self.assertFalse(result['complete'])
        self.assertEqual([i['id'] for i in result['advertisers']], ['600', '601'])
        self.assertIn('2 个投放户', result['message'])

    def test_time_limit_is_partial_even_when_other_workspaces_remain(self):
        def handler(path, params):
            self.assertEqual(path, aa._EBP)
            return {'accounts': [{'account_id': 601}], 'cursor':'next-page'}
        with patch.object(aa, '_MAX_SECONDS', 5), patch.object(aa.time, 'monotonic', side_effect=[0,1,2,6]):
            result = self.scan([root(30, 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN'), root(31, 'CUSTOMER_ADMIN')], handler)
        self.assertFalse(result['complete'])
        self.assertIn('时间上限', result['message'])
        self.assertEqual([i['id'] for i in result['advertisers']], ['601'])

    def test_malformed_restricted_customer_does_not_issue_unscoped_agent_read(self):
        result = self.scan([root(70, 'PLATFORM_ROLE_QIANCHUAN_AGENT', company_list=[{}])])
        self.assertFalse(result['complete'])
        self.assertEqual(result['advertisers'], [])

    def test_agent_restricted_company_list_is_retained_across_cursor_and_only_pc_shop(self):
        def handler(path, params):
            if path == aa._SHOP:
                self.assertNotIn('permission', params)
                return page('list', [501], adv_id_list=[{'adv_id': 501, 'adv_name': '店铺账号'}])
            self.assertEqual(path, aa._AGENT)
            self.assertEqual(params['company_ids'], [61, 62])
            self.assertNotIn('page', params)
            first = 'cursor' not in params
            if not first:
                self.assertEqual(params['cursor'], '839')
            return {'account_source': 'QIANCHUAN', 'list': [501 if first else 502],
                    'cursor_page_info': {'has_more': int(first), 'cursor': 839, 'total_number': 2}}
        roots = [root(30, 'PLATFORM_ROLE_QIANCHUAN_AGENT', company_list=[{'customer_company_id':61},
                                                                        {'customer_company_id':62}]),
                 root(40, 'PLATFORM_ROLE_SHOP_ACCOUNT')]
        found = self.scan(roots, handler)
        self.assertTrue(found['complete'])
        self.assertEqual(found['advertisers'][0]['name'], '店铺账号')
        self.assertEqual(found['advertisers'][0]['workspace_ids'], ['30','40'])

    def test_team_pagination_cannot_claim_complete_with_duplicate_ids_or_changed_count(self):
        def handler(path, params):
            if path == aa._EBP:
                raise aa.AccountReadError('平台接口未授权', 40002)
            if path == aa._TREE:
                return {'sub_team': []}
            return page('account_list', [{'account_id': 42}], params['page'], 2, 2)
        found = self.scan([root(40, 'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN')], handler)
        self.assertEqual([i['id'] for i in found['advertisers']], ['42'])
        self.assertFalse(found['complete'])

    def test_access_token_error_aborts_without_alternate_route(self):
        paths = []
        def handler(path, params):
            paths.append(path)
            raise aa.AccountReadError('令牌过期', 40102)
        with self.assertRaises(aa.TokenInvalid):
            self.scan([root(1, 'CUSTOMER_ADMIN')], handler)
        self.assertEqual(paths, [aa._STANDARD_V3])
        for code in (40102, 40104):
            self.assertTrue(aa.token_invalid_code(code))
        for code in (40002, 40100, 40103, 40105, 40107, 40113, 40115, 40118, 50000, None):
            self.assertFalse(aa.token_invalid_code(code), code)

    def test_http_contract_and_error_privacy(self):
        with patch.object(aa.http.client, 'HTTPSConnection') as connect:
            http = connect.return_value
            response = http.getresponse.return_value
            response.status = 200
            response.read.return_value = b'{"code":0,"data":{"list":[]}}'
            aa._request(aa._ROOTS, {'access_token':'fixture'}, 'fixture')
            self.assertEqual(parse_qs(urlsplit(http.request.call_args.args[1]).query)['access_token'], ['fixture'])
            self.assertEqual(http.request.call_args.kwargs['headers']['Access-Token'], 'fixture')
            aa._request(aa._STANDARD_V3, {'filter':{'account_type':'QIANCHUAN'}}, 'fixture')
            params = parse_qs(urlsplit(http.request.call_args.args[1]).query)
            self.assertEqual(json.loads(params['filter'][0]), {'account_type':'QIANCHUAN'})
            response.status = 401
            response.read.return_value = b'{"code":40102,"message":"avoid logging fixture token"}'
            with self.assertRaises(aa.TokenInvalid) as failure:
                aa._request(aa._ROOTS, {'access_token':'fixture'}, 'fixture')
            self.assertNotIn('fixture', str(failure.exception))

    def test_cancellation_rechecked_after_official_call(self):
        with self.assertRaises(aa.TokenInvalid):
            self.scan([root(1, 'ADVERTISER')], active=Mock(side_effect=[True, False]))


if __name__ == '__main__':
    unittest.main()
