import hashlib
import hmac
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import MagicMock, patch
from urllib.parse import urlsplit, parse_qs

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'source'))
from doudian_catalog import DoudianCatalog


def row(pid):
    return {'product_id': pid, 'name': '样衣', 'status': '0', 'check_status': 3}


class ShopCatalogTests(unittest.TestCase):
    def setUp(self):
        self.api = DoudianCatalog('app', 'app-secret', 'shop-token')

    def test_signed_official_request_and_terminal_empty_page(self):
        connection = MagicMock()
        response = connection.getresponse.return_value
        response.status = 200
        pid = 2000000000000004219
        pages = [{'total': 1, 'data':[row(pid)], 'cursor_id':'next'}, {'total':'1','data':[]}]
        response.read.side_effect = [json.dumps({'code':10000,'data':p}).encode() for p in pages]
        with patch('doudian_catalog.http.client.HTTPSConnection', return_value=connection) as https, patch('doudian_catalog.time.time', return_value=1720000000):
            self.assertEqual(self.api.catalog(), [{'id':str(pid),'name':'样衣'}])
        self.assertEqual(https.call_args.args, ('openapi-fxg.jinritemai.com',))
        first, second = connection.request.call_args_list
        query = parse_qs(urlsplit(first.args[1]).query)
        self.assertEqual((first.args[0],urlsplit(first.args[1]).path), ('POST','/product/listV2'))
        self.assertEqual(first.kwargs['body'], b'{"check_status":3,"page":1,"size":100,"status":0,"use_cursor":true}')
        plain = b'app-secretapp_keyappmethodproduct.listV2param_json' + first.kwargs['body'] + b'timestamp1720000000v2app-secret'
        self.assertEqual(query['sign'], [hmac.new(b'app-secret',plain,hashlib.sha256).hexdigest()])
        self.assertEqual(query['sign_method'], ['hmac-sha256'])
        self.assertEqual(json.loads(second.kwargs['body'])['cursor_id'], 'next')
        self.assertEqual(connection.close.call_count, 2)

    def test_valid_empty_directory(self):
        with patch.object(self.api, '_page', return_value={'total':0,'data':[]}):
            self.assertEqual(self.api.catalog(), [])

    def test_truncated_or_unstable_catalog_cannot_be_used(self):
        cases = [
            [None], [{'data': []}], [{'total':2,'data':[]}], [{'total':1,'data':[row(4)]}],
            [{'total':2,'data':[row(4)],'cursor_id':'A'}, {'total':2,'data':[row(5)],'cursor_id':'A'}],
            [{'total':2,'data':[row(4)],'cursor_id':'A'}, {'total':2,'data':[row(4)],'cursor_id':'B'}],
            [{'total':1,'data':[row(4)],'cursor_id':'A'}, {'total':2,'data':[]}],
            [{'total':1,'data':[dict(row(3), status=1)]}], [{'total':1,'data':[row(1.23)]}],
        ]
        for pages in cases:
            with self.subTest(pages=pages), patch.object(self.api, '_page', side_effect=pages):
                with self.assertRaises(RuntimeError):
                    self.api.catalog()

    def test_business_error_and_redirect_do_not_disclose_or_retry_credentials(self):
        for status in [200, 302]:
            connection = MagicMock()
            response = connection.getresponse.return_value
            response.status = status
            response.read.return_value = b'{"code":40004,"sub_msg":"shop-token"}'
            with patch('doudian_catalog.http.client.HTTPSConnection', return_value=connection):
                with self.assertRaises(RuntimeError) as captured:
                    self.api.catalog()
            self.assertNotIn('shop-token', str(captured.exception))
            self.assertEqual(connection.request.call_count, 1)


if __name__ == '__main__':
    unittest.main()
