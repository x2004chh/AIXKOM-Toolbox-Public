"""Authorized in-stock catalog via Douyin Shop's product.listV2 cursor API."""
import hashlib
import hmac
import http.client
import json
import re
import time
from urllib.parse import urlencode


class DoudianCatalog:
    """Read the authorized shop's online and approved products; never follow redirects."""

    def __init__(self, app_key, app_secret, token):
        credentials = (app_key, app_secret, token)
        if not all(isinstance(value, str) and value.strip() for value in credentials):
            raise ValueError('请完整填写抖店应用 Key、Secret 和店铺授权令牌。')
        self.app_key, self._secret, self._token = (value.strip() for value in credentials)

    def _page(self, cursor):
        method = 'product.listV2'
        timestamp = str(int(time.time()))
        params = dict(status=0, check_status=3, use_cursor=True, size=100, page=1)
        if cursor:
            params['cursor_id'] = cursor
        body = json.dumps(params, ensure_ascii=False, separators=(',', ':'), sort_keys=True)
        content = f'{self._secret}app_key{self.app_key}method{method}param_json{body}timestamp{timestamp}v2{self._secret}'
        sign = hmac.new(self._secret.encode(), content.encode(), hashlib.sha256).hexdigest()
        query = urlencode(dict(method=method, app_key=self.app_key, access_token=self._token,
                               timestamp=timestamp, v='2', sign=sign, sign_method='hmac-sha256'))
        connection = http.client.HTTPSConnection('openapi-fxg.jinritemai.com', timeout=25)
        try:
            connection.request('POST', '/product/listV2?' + query, body=body.encode(),
                               headers={'Content-Type': 'application/json', 'Accept': 'application/json'})
            response = connection.getresponse()
            if response.status != 200:
                raise RuntimeError(f'抖店商品目录请求失败，HTTP {response.status}。')
            raw = response.read()
        except (OSError, http.client.HTTPException):
            raise RuntimeError('抖店商品目录网络请求失败，请检查连接后重试。') from None
        finally:
            connection.close()
        try:
            result = json.loads(raw)
        except (ValueError, UnicodeError):
            raise RuntimeError('抖店商品目录未返回有效 JSON。') from None
        if not isinstance(result, dict):
            raise RuntimeError('抖店商品目录响应格式异常。')
        if str(result.get('code')) != '10000':
            code = str(result.get('code', ''))
            if not code.isdigit():
                code = '未知'
            raise RuntimeError(f'抖店商品目录读取失败（{code}），请核对店铺授权、商品查询权限及调用频次。')
        return result.get('data')

    def catalog(self):
        products = {}
        cursors = set()
        cursor = ''
        expected = None
        while True:
            data = self._page(cursor)
            if not isinstance(data, dict) or not isinstance(data.get('data'), list):
                raise RuntimeError('抖店目录缺少商品列表，未能完整扫描。')
            total = str(data.get('total', ''))
            if not re.fullmatch(r'[0-9]+', total):
                raise RuntimeError('抖店目录未返回有效的商品总数。')
            if expected is None:
                expected = int(total)
            if int(total) != expected:
                raise RuntimeError('扫描期间店铺商品总数已变动，请重新扫描。')
            rows = data['data']
            if not rows:
                if len(products) != expected and not (expected == 10000 and len(products) > 10000):
                    raise RuntimeError('抖店目录返回的商品数量不完整，请重新扫描。')
                return list(products.values())
            for item in rows:
                if not isinstance(item, dict):
                    raise RuntimeError('抖店目录包含格式异常的商品。')
                pid = str(item.get('product_id', ''))
                if not re.fullmatch(r'[1-9][0-9]*', pid):
                    raise RuntimeError('抖店目录包含无效商品 ID。')
                if str(item.get('status')) != '0' or str(item.get('check_status')) != '3':
                    raise RuntimeError('抓取期间商品上下架或审核状态已变更，请刷新目录。')
                if pid in products:
                    raise RuntimeError('抖店目录翻页出现重复商品，请重新扫描。')
                products[pid] = {'id':pid, 'name':str(item.get('name') or pid)}
            cursor = data.get('cursor_id')
            if not isinstance(cursor, str) or not cursor or cursor in cursors:
                raise RuntimeError('抖店目录游标缺失或重复，未能完整扫描。')
            cursors.add(cursor)
