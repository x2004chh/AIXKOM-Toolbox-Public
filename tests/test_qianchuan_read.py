"""Offline tests using the official SDK's JSON field names. No account access."""
import io
import json
import sys
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import Mock, patch
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, urlparse
from weakref import WeakValueDictionary

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "source"))
from qianchuan_read import QianchuanRead, QianchuanReadError, WriteOutcomeUnknown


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


class QianchuanReadTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch('qianchuan_read._ACCOUNT_GATES', WeakValueDictionary()))
        self.api = QianchuanRead("example-test-token", "100")

    def reply(self, *data):
        self.api.request = Mock(side_effect=data)

    def test_transport(self):
        self.api._opener = Mock()
        self.api._opener.open.return_value = io.BytesIO(b'{"code":0,"data":{}}')
        self.api.request("uni_promotion/list/", {"filtering": {"having_cost": "ALL"}})
        req = self.api._opener.open.call_args.args[0]
        url = urlparse(req.full_url)
        self.assertEqual(url.hostname, "api.oceanengine.com")
        self.assertNotIn("example-test-token", req.full_url)
        self.assertEqual(json.loads(parse_qs(url.query)["filtering"][0]), {"having_cost": "ALL"})
        self.api._opener.open.return_value = io.BytesIO(b'{"code":40001,"message":"example-test-token invalid"}')
        with self.assertRaises(QianchuanReadError) as err:
            self.api.request("overall_video/create", {}, "POST")
        self.assertEqual(err.exception.business_code, 40001)
        self.assertNotIn("example-test-token", str(err.exception))
        with self.assertRaises(QianchuanReadError):
            self.api.request("https://example.invalid/test", {})

    def test_validate(self):
        self.reply({"list": [{"advertiser_id": 100}]}, {"list": []})
        self.assertEqual(self.api.validate()["id"], "100")
        with self.assertRaises(QianchuanReadError):
            self.api.validate()

    def test_account_list_propagates_limit_and_permissions_without_retrying(self):
        from qianchuan_product_roster import api_product_roster
        pid = '2000000000000004012'
        def client(advertiser):
            api = QianchuanRead('example-test-token', str(10000000 + advertiser))
            api._opener = Mock()
            return api
        for status, seconds, flag in [(429, '90', 'rate_limited'), (403, '45', 'permission_denied'),
                                     (503, '60', 'service_unavailable')]:
            with self.subTest(http=status):
                api = client(status)
                api._opener.open.side_effect = HTTPError('https://api.oceanengine.com', status, 'test',
                                                       {'Retry-After': seconds}, io.BytesIO())
                row = api_product_roster(api, pid, api.advertiser_id)
                api._opener.open.assert_called_once()
                self.assertTrue(row[flag])
                self.assertEqual(row['retry_after'], int(seconds))
                self.assertFalse(row['roster_complete'])
                self.assertEqual(row['accounts'], [])

        api = client(101)
        payload = io.BytesIO(b'{"code":40100,"message":"rate limit"}')
        payload.headers = {'Retry-After': 'Thu, 01 Jan 1970 00:02:00 GMT'}
        api._opener.open.return_value = payload
        with patch('qianchuan_read.time.time', return_value=19.4):
            row = api_product_roster(api, pid, api.advertiser_id)
        self.assertTrue(row['rate_limited'])
        self.assertEqual(row['retry_after'], 101)

        api = client(102)
        api._opener.open.side_effect = TimeoutError()
        row = api_product_roster(api, pid, api.advertiser_id)
        self.assertTrue(row['service_unavailable'])
        self.assertFalse(row['rate_limited'])

    def test_shared_endpoint_limit_avoids_sending_later_product_requests(self):
        self.api._opener = Mock()
        self.api._opener.open.side_effect = [
            HTTPError('https://api.oceanengine.com', 429, 'limited', {'Retry-After': '85'}, io.BytesIO()),
            io.BytesIO(b'{"code":0,"data":{}}'),
        ]
        with patch('qianchuan_read.time.monotonic', return_value=100):
            with self.assertRaises(QianchuanReadError):
                self.api.request('overall_aweme/list', {'product_id': 1})
        with patch('qianchuan_read.time.monotonic', return_value=151):
            with self.assertRaises(QianchuanReadError) as pending:
                self.api.request('overall_aweme/list', {'product_id': 2})
        self.assertTrue(pending.exception.rate_limited)
        self.assertEqual(pending.exception.retry_after, 34)
        self.api._opener.open.assert_called_once()
        with patch('qianchuan_read.time.monotonic', return_value=186):
            self.assertEqual(self.api.request('overall_aweme/list', {'product_id': 2}), {})
        self.assertEqual(self.api._opener.open.call_count, 2)

    def test_transient_read_retries_twice_then_opens_cooldown(self):
        self.api._opener = Mock()
        self.api._opener.open.side_effect = TimeoutError()
        with patch('qianchuan_read._READ_INTERVAL', 0), patch('qianchuan_read.time.sleep') as sleep:
            with self.assertRaises(QianchuanReadError) as error:
                self.api.request('advertiser/type/get', {})
            self.assertEqual(error.exception.category, 'service')
            self.assertEqual([call.args[0] for call in sleep.call_args_list], [0.5, 1.0])
            with self.assertRaises(QianchuanReadError):
                self.api.request('advertiser/type/get', {})
        self.assertEqual(self.api._opener.open.call_count, 3)

    def test_large_retry_after_is_capped_for_the_advertiser(self):
        other_path = QianchuanRead('example-test-token', '100')
        self.api._opener = Mock()
        other_path._opener = Mock()
        self.api._opener.open.side_effect = HTTPError(
            'https://example.invalid', 429, 'limited', {'Retry-After': '9' * 5000}, io.BytesIO())
        other_path._opener.open.return_value = io.BytesIO(b'{"code":0,"data":{}}')
        with patch('qianchuan_read.time.monotonic', return_value=100):
            with self.assertRaisesRegex(QianchuanReadError, '已按上限暂停') as initial:
                self.api.request('advertiser/type/get', {})
        self.assertEqual(initial.exception.retry_after, 3600)
        self.api._opener.open.assert_called_once()
        with patch('qianchuan_read.time.monotonic', return_value=3699):
            with self.assertRaisesRegex(QianchuanReadError, '已按上限暂停') as held:
                other_path.request('overall_aweme/list', {})
        self.assertEqual(held.exception.retry_after, 1)
        other_path._opener.open.assert_not_called()
        with patch('qianchuan_read.time.monotonic', return_value=3700):
            self.assertEqual(other_path.request('overall_aweme/list', {}), {})

    def test_invalid_and_negative_retry_after_use_the_default_hold(self):
        for advertiser, header in enumerate(('invalid', '-90'), start=101):
            with self.subTest(header=header):
                api = QianchuanRead('example-test-token', str(advertiser))
                api._opener = Mock()
                api._opener.open.side_effect = [
                    HTTPError('https://example.invalid', 429, 'limited', {'Retry-After': header}, io.BytesIO())
                    for _ in range(3)]
                with patch('qianchuan_read.time.monotonic', return_value=100), patch('qianchuan_read.time.sleep'):
                    with self.assertRaises(QianchuanReadError) as initial:
                        api.request('advertiser/type/get', {})
                    self.assertIsNone(initial.exception.retry_after)
                    with self.assertRaises(QianchuanReadError) as held:
                        api.request('overall_aweme/list', {})
                self.assertEqual(held.exception.retry_after, 30)
                self.assertEqual(api._opener.open.call_count, 3)

    def test_short_retry_after_is_honored_and_read_recovers(self):
        self.api._opener = Mock()
        self.api._opener.open.side_effect = [
            HTTPError('https://example.invalid', 429, 'limited', {'Retry-After': '2'}, io.BytesIO()),
            io.BytesIO(b'{"code":0,"data":{}}'),
        ]
        with patch('qianchuan_read._READ_INTERVAL', 0), patch('qianchuan_read.time.sleep') as sleep:
            self.assertEqual(self.api.request('advertiser/type/get', {}), {})
        sleep.assert_called_once_with(2)

    def test_global_read_limit_and_shared_account_gate(self):
        clients = [QianchuanRead('fixture', str(advertiser)) for advertiser in (101, 101, 102, 103, 104, 105)]
        self.assertIs(clients[0]._read_gate, clients[1]._read_gate)
        entered = threading.Semaphore(0)
        release = threading.Event()

        def response(*_):
            entered.release()
            if not release.wait(5):
                raise AssertionError('test did not release blocked reads')
            return {}

        for client in clients:
            client._response = response
        with ThreadPoolExecutor(max_workers=len(clients)) as pool:
            pending = [pool.submit(client.request,'advertiser/type/get', {}) for client in clients]
            try:
                for _ in range(4):
                    self.assertTrue(entered.acquire(timeout=3))
                self.assertFalse(entered.acquire(timeout=0.1))
            finally:
                release.set()
            self.assertEqual([result.result() for result in pending], [{}] * len(clients))

    def test_rate_cooldown_is_shared_by_advertiser_across_paths(self):
        second_client = QianchuanRead('fixture', '100')
        self.api._opener = Mock()
        self.api._opener.open.side_effect = HTTPError(
            'https://example.invalid', 429, 'limited', {'Retry-After': '80'}, io.BytesIO())
        second_client._opener = Mock()
        with self.assertRaises(QianchuanReadError):
            self.api.request('advertiser/type/get', {})
        with self.assertRaises(QianchuanReadError) as error:
            second_client.request('overall_aweme/list', {})
        self.assertTrue(error.exception.rate_limited)
        second_client._opener.open.assert_not_called()

    def test_write_timeouts_are_unknown_and_never_replayed(self):
        self.api._opener = Mock()
        for cause, code in ((TimeoutError(), None), (URLError(TimeoutError()), None),
                            (HTTPError('https://example.invalid', 504, 'timeout', {}, io.BytesIO()), None),
                            (io.BytesIO(b'{"code":50000}'), 50000)):
            with self.subTest(type=type(cause).__name__):
                self.api._opener.open.reset_mock(side_effect=True)
                self.api._opener.open.side_effect = [cause]
                with self.assertRaises(WriteOutcomeUnknown) as error:
                    self.api.request('overall_video/create', {}, 'POST')
                self.api._opener.open.assert_called_once()
                self.assertIn('结果未知，需查回执', str(error.exception))
                self.assertEqual(error.exception.detail['next_action'], 'reconcile')
                self.assertEqual(error.exception.detail['write_state'], 'unknown')
                self.assertEqual(error.exception.detail['business_code'], code)
                self.assertFalse(error.exception.detail['retryable'])

    def test_gateway_failure_does_not_establish_write_rejection(self):
        from qianchuan_write import QianchuanWrite, WriteUncertain

        self.api._opener = Mock()
        self.api._opener.open.side_effect = HTTPError('https://example.invalid', 503, 'busy', {},
                                                     io.BytesIO(b'{"code":40002}'))
        with self.assertRaises(WriteUncertain):
            QianchuanWrite(self.api)._post('overall_video/create', {})
        self.api._opener.open.assert_called_once()

    def test_http_403_with_and_without_application_code(self):
        for index, (payload, category, hint) in enumerate(((b'{"code":40002}', 'permission', '授权范围'),
                                                          (b'<html>', 'forbidden', 'IP 白名单'))):
            with self.subTest(category=category):
                client = QianchuanRead('fixture', str(101 + index))
                client._opener = Mock()
                client._opener.open.side_effect = HTTPError('https://example.invalid', 403, 'denied', {},
                                                          io.BytesIO(payload))
                with self.assertRaises(QianchuanReadError) as error:
                    client.request('advertiser/type/get', {})
                self.assertEqual(error.exception.category, category)
                self.assertIn(hint, str(error.exception))
                client._opener.open.assert_called_once()

    def test_manual_account_verification_checks_the_actual_advertiser(self):
        self.reply({'aweme_id_list': []}, {'list': []})
        self.api.validate_account_access()
        self.api.request.assert_called_once_with('aweme/authorized/get', {
            'advertiser_id': 100, 'page': 1, 'page_size': 10,
            'filtering': {'marketing_goal': 'VIDEO_PROM_GOODS'},
        })
        with self.assertRaises(QianchuanReadError):
            self.api.validate_account_access()

    def test_catalog_counts_by_author_without_cursor(self):
        authors = {"aweme_id_list": [{"aweme_id": 77}], "page_info": {"total_page": 1}}
        self.reply(authors, {"product_list": [{"id": 10, "name": "服装"}],
                    "page_info": {"total_page": 2, "total_number": 2, "cursor": 890}},
                   {"product_list": [{"id": 20, "channel_type": "STAR_SELL", "channel_id": 22}],
                    "page_info": {"total_page": 2, "total_number": 2}},
                   {"product_list": [{"id": 10}], "page_info": {"total_page": 1}})
        result = self.api.catalog()
        self.assertTrue(result["complete"])
        self.assertEqual(result["items"][1]["id"], "20")
        self.assertIsNone(result["items"][1]["main_product_id"])
        self.assertNotIn("cursor", self.api.request.call_args_list[2].args[1])
        self.assertEqual(self.api.request.call_args_list[2].args[1]["page_size"], 30)
        self.assertEqual(self.api.request.call_args_list[2].args[1]["aweme_id"], 77)
        self.assertTrue(result["items"][0]["eligible"])
        self.assertFalse(result["items"][1]["eligible"])
        self.reply(authors, {"product_list": [{"id": 10}], "page_info": {"total_page": 2, "total_number": 2}},
                   QianchuanReadError("读取超时"))
        result = self.api.catalog()
        self.assertEqual(len(result["items"]), 1)
        self.assertFalse(result["complete"])
        self.assertTrue(result["warnings"])

    def test_accounts(self):
        self.reply({"bind_aweme_user_infos": [
            {"aweme_user_info": {"aweme_id": 10}, "product_uni_prom_info": {"is_allow_mall": True},
             "product_disable_reasons": ["IS_ROI2_GROUP_CREATED"]},
            {"aweme_user_info": {"aweme_id": 20}}],
            "pagination": {"page": 1, "total_page": 1}})
        a, b = self.api.accounts("555")["items"]
        self.assertTrue(a["occupied"])
        self.assertFalse(a["eligible"])
        self.assertTrue(a["mall"])
        self.assertIsNone(b["mall"])
        self.assertIsNone(b["occupied"])
        self.assertEqual(self.api.request.call_args.args[1]["filter"]["product_id"], 555)

    def test_videos(self):
        self.reply({"video_list": [{"aweme_item_id": 90, "is_recommend": 1, "image_mode": "VIDEO_VERTICAL"}],
                    "page_info": {"has_more": 1, "cursor": 441}},
                   {"video_list": [{"aweme_item_id": 91, "is_recommend": 0, "image_mode": "VIDEO_LARGE"}],
                    "page_info": {"has_more": 0}})
        r = self.api.videos("8", "9")
        self.assertTrue(r["complete"])
        self.assertEqual([row["id"] for row in r["items"]], ["90", "91"])
        self.assertEqual([row["recommended"] for row in r["items"]], [True, False])
        self.assertIsNone(r["items"][1]["eligible"])
        self.assertEqual(self.api.request.call_args.args[1]["cursor"], 441)
        self.assertEqual(self.api.request.call_args.args[1]["filtering"], {"product_id": 8})
        self.reply({"video_list": [{"aweme_item_id": 123, "is_recommend": 1}],
                    "page_info": {"has_more": 0}})
        ambiguous = self.api.videos("8", "9")
        self.assertFalse(ambiguous["complete"])
        self.assertEqual(ambiguous["items"], [])
        self.reply({"page_info": {"has_more": 0}})
        self.assertFalse(self.api.videos("8", "9")["complete"])
        self.reply({"video_list": [], "page_info": {"has_more": 0}})
        self.assertTrue(self.api.videos("8", "9")["complete"])

    def test_filtered_empty_video_page_advances(self):
        self.reply({"video_list": [], "page_info": {"has_more": 1, "cursor": 883}},
                   {"video_list": [{"aweme_item_id": 13, "image_mode": "VIDEO_VERTICAL"}],
                    "page_info": {"has_more": 0}})
        result = self.api.videos("8", "9")
        self.assertTrue(result["complete"])
        self.assertEqual([row["id"] for row in result["items"]], ["13"])

    def test_plans(self):
        self.reply({"ad_list": [{"ad_info": {"id": 10001, "status": "DISABLE"}},
                                {"ad_info": {"id": 10002, "status": "DELETE"}}],
                    "page_info": {"page": 1, "total_page": 1}},
                   {"ad_list": [], "page_info": {"total_page": 0}},
                   {"ad_list": [{"ad_info": {"id": 10001, "status": "DELETE"}}],
                    "page_info": {"page": 1, "total_page": 1}},
                   {"ad_list": [], "page_info": {"total_page": 0}},
                   {"ad_id": 10001, "product_infos": [{"product_id": 101}, {"product_id": 102}],
                    "delivery_setting": {"budget": 50.0, "roi2_goal": 2.0, "no_aweme_id": True,
                                         "smart_bid_type": "SMART_BID_CUSTOM",
                                         "deep_external_action": "AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI"}})
        result = self.api.plans()
        self.assertTrue(result["complete"])
        self.assertTrue(result["history_complete"])
        self.assertIsNone(result["window"])
        self.assertEqual(len(result["items"]), 1)
        self.assertEqual([p["id"] for p in result["deleted_items"]], ["10002"])
        p = result["items"][0]
        self.assertEqual(p["smart_bid_type"], "SMART_BID_CUSTOM")
        self.assertEqual(p["deep_external_action"], "AD_CONVERT_TYPE_LIVE_PURE_PAY_ROI")
        self.assertTrue(p["coverage_complete"])
        self.assertEqual(p["products"], ["101", "102"])
        self.assertEqual(p["coverage"][0], {"product_id": "101", "account_id": None, "mall": True})
        args = self.api.request.call_args_list
        self.assertEqual(args[0].args[1]["filtering"], {"status": "ALL_INCLUDE_DELETED", "having_cost": "ALL",
                                                        "smart_bid_type":"SMART_BID_CUSTOM"})
        self.assertEqual(args[1].args[1]["filtering"]["smart_bid_type"], "SMART_BID_CONSERVATIVE")
        self.assertNotIn("start_time", args[0].args[1])
        self.assertEqual(args[2].args[1]["adlab_scene"], "UNI_PROJECT")

    def test_no_cartesian_guess_for_multi_product(self):
        self.reply({"ad_id": 22, "product_infos": [{"product_id": 101}, {"product_id": 102}],
                    "aweme_infos": [{"aweme_uid": 201}, {"aweme_uid": 202}],
                    "multi_product_creative_list": [{"product_id": 101, "aweme_uid": 201}]},
                   {"bind_aweme_user_infos": [{"aweme_user_info": {"aweme_id": 201}}],
                    "pagination": {"page": 1, "total_page": 1}})
        row = self.api._summary({"ad_info": {"id": 22}}, "OVERALL_PROJECT")
        self.api._expand(row, {})
        self.assertFalse(row["coverage_complete"])
        self.assertEqual(row["coverage"], [{"product_id": "101", "account_id": "201", "mall": None},
                                            {"product_id": "102", "account_id": None, "mall": None}])

    def test_entire_store(self):
        self.reply({"ad_id": 22, "uni_prom_shop_id": 123})
        row = self.api._summary({"ad_info": {"id": 22}}, "OVERALL_PROJECT")
        self.api._expand(row, {})
        self.assertTrue(row["whole_shop"])
        self.assertFalse(row["coverage_complete"])

    def test_final_api_fallback_only_queries_target_product_and_its_author_roster(self):
        from qianchuan_account_lookup import authorized_lookup, plan_action
        target,other='3770000000000000001','3770000000000000002'
        p1,p2='911111111','922222222'
        a1,a2='333333333','444444444'
        def request(path,data):
            if path=='uni_promotion/list':
                f=data['filtering']
                self.assertEqual((f['search_keyword_type'],f['search_keyword']),('PRODUCT',target))
                ids=[p1,p2] if data['adlab_scene']=='OVERALL_PROJECT' and f['smart_bid_type']=='SMART_BID_CUSTOM' else []
                return {'ad_list':[{'ad_info':{'id':p,'status':'DISABLE'},'product_info':[{'product_id':target}]} for p in ids],
                        'page_info':{'page':1,'total_page':1}}
            if path=='uni_promotion/ad/detail':
                pid=str(data['ad_id'])
                products=[target,other] if pid==p1 else [target]
                return {'ad_id':pid,'product_infos':[{'product_id':p} for p in products],
                        'multi_product_creative_list':[dict(product_id=p,aweme_uid=a1 if pid==p1 and p==target else a2) for p in products]}
            self.assertEqual((path,str(data['filter']['product_id'])),('overall_aweme/list',target))
            return {'bind_aweme_user_infos':[{'aweme_user_info':dict(aweme_id=a,aweme_show_id=h)} for a,h in
                                             ((a1,'samplealpha1'),(a2,'demo002'))], 'pagination':{'page':1,'total_page':1}}
        self.api.request=Mock(side_effect=request)
        data=dict(product_ids=[target],account_ids=['samplealpha1','demo002'],single_product_only=True)
        result=authorized_lookup(self.api,data)
        self.assertEqual(plan_action(result['items'][0]),'skip')
        paths=[c.args[0] for c in self.api.request.call_args_list]
        self.assertEqual([paths.count(k) for k in ('uni_promotion/list','uni_promotion/ad/detail','overall_aweme/list')],[4,2,1])

    def test_final_api_stops_on_denied_index_or_first_detail_returning_an_unrelated_product(self):
        from qianchuan_account_lookup import authorized_lookup, plan_action
        target,other='3770000000000000001','3770000000000000002'
        data=dict(product_ids=[target],account_ids=['samplealpha1','demo002'],single_product_only=True)
        self.api.request=Mock(side_effect=QianchuanReadError('当前接口频控',40100))
        failed=authorized_lookup(self.api,data)
        self.assertEqual(plan_action(failed['items'][0]),'review')
        self.assertIn('频控',failed['exact_search_error'])
        self.api.request.assert_called_once()
        def request(path,args):
            if path=='uni_promotion/list':
                self.assertEqual(args['filtering']['search_keyword'],target)
                ads=[{'ad_info':{'id':str(911111111+i),'status':'DISABLE'}} for i in range(69)]
                return {'ad_list':ads,'page_info':{'page':1,'total_page':1}}
            self.assertEqual(path,'uni_promotion/ad/detail')
            return {'ad_id':args['ad_id'],'product_infos':[{'product_id':other}],'aweme_id':'333333333'}
        self.api.request=Mock(side_effect=request)
        result=authorized_lookup(self.api,data)
        self.assertEqual(plan_action(result['items'][0]),'review')
        self.assertIn('搜索不一致',result['exact_search_error'])
        self.assertEqual(sum(c.args[0]=='uni_promotion/ad/detail' for c in self.api.request.call_args_list),1)

    def test_final_api_reports_a_throttled_author_roster_without_fanning_out_to_other_plans(self):
        from qianchuan_account_lookup import authorized_lookup, plan_action
        target='3770000000000000001'
        def request(path,args):
            if path=='uni_promotion/list':
                return {'ad_list':[{'ad_info':{'id':p,'status':'DISABLE'},'product_info':[{'product_id':target}]}
                                   for p in ('911111111','922222222')],'page_info':{'page':1,'total_page':1}}
            if path=='uni_promotion/ad/detail':
                return {'ad_id':args['ad_id'],'product_infos':[{'product_id':target}],'aweme_id':'333333333'}
            self.assertEqual(path,'overall_aweme/list')
            raise QianchuanReadError('当前接口频控',40100)
        self.api.request=Mock(side_effect=request)
        result=authorized_lookup(self.api,dict(product_ids=[target],account_ids=['samplealpha1','demo002'],single_product_only=True))
        self.assertEqual(plan_action(result['items'][0]),'review')
        self.assertTrue(result['rate_limited'])
        self.assertIn('频控',result['exact_search_error'])
        paths=[c.args[0] for c in self.api.request.call_args_list]
        self.assertEqual((paths.count('uni_promotion/ad/detail'),paths.count('overall_aweme/list')),(1,1))

    def test_limited_detail_affects_only_possible_products_and_is_not_repeated(self):
        from qianchuan_account_lookup import authorized_lookup
        a,b,c='3770000000000000001','3770000000000000002','3770000000000000003'
        first,limited='911111111','922222222'
        product_of={first:a,limited:b}
        detail_calls=[]
        filters=[]
        throttle_list=False
        def request(path,params):
            if path=='uni_promotion/list':
                f=params['filtering']
                product=f.get('search_keyword')
                ids=list(product_of) if params['adlab_scene']=='OVERALL_PROJECT' and f['smart_bid_type']=='SMART_BID_CUSTOM' else []
                if product:
                    self.assertEqual(f['search_keyword_type'],'PRODUCT')
                    filters.append(product)
                    if throttle_list:
                        raise QianchuanReadError('40100',40100)
                    ids=[p for p in ids if product_of[p]==product]
                return {'ad_list':[{'ad_info':{'id':p,'status':'DISABLE','modify_time':'2026-11-30 09:00:00'},
                                    'product_info':[{'product_id':product_of[p]}]} for p in ids],
                        'page_info':{'page':1,'total_page':1}}
            if path=='uni_promotion/ad/detail':
                plan=str(params['ad_id'])
                detail_calls.append(plan)
                if plan==limited:raise QianchuanReadError('40100',40100)
                return {'ad_id':plan,'product_infos':[{'product_id':a}],'aweme_id':'333333333'}
            self.assertEqual(path,'overall_aweme/list')
            return {'bind_aweme_user_infos':[{'aweme_user_info':{'aweme_id':'333333333','aweme_show_id':'demo002'}}],
                    'pagination':{'page':1,'total_page':1}}
        self.api.request=request
        def lookup(ids):
            return authorized_lookup(self.api,{'product_ids':ids,'account_ids':['demo002']})
        result=lookup([a,b,c])
        self.assertEqual([p['status'] for p in result['items']],['covered','review','missing'])
        self.assertTrue(result['rate_limited'])
        self.assertIn(c,filters)
        self.assertEqual(detail_calls,[first,limited])
        self.assertEqual(lookup([a])['items'][0]['status'],'covered')
        self.assertEqual(detail_calls,[first,limited])
        throttle_list=True
        current=lookup([a,b,c])
        self.assertEqual(current['items'][2]['status'],'review')
        self.assertIn('限流',current['items'][2]['accounts'][0]['reason'])

