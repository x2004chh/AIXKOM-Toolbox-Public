"""Ocean Engine PC Qianchuan v1.0 read adapter (official Go SDK v1.1.98).

List results have items, complete, warnings and scope. Completeness concerns
that endpoint and advertiser only. Current plan-list requests omit date
filters and report history_complete after reading both scenes and bid modes. IDs are strings; unknown booleans are None.
"""
import errno
import json
import math
import re
import threading
import time
from email.utils import parsedate_to_datetime
from http.client import HTTPException
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import HTTPRedirectHandler, Request, build_opener
from weakref import WeakValueDictionary

from qianchuan_errors import API_RECOVERY, classify_api_error


_READ_SLOTS = threading.BoundedSemaphore(4)
_ACCOUNT_LOCK = threading.Lock()
_ACCOUNT_GATES = WeakValueDictionary()
_READ_INTERVAL = 0.2
_READ_BACKOFF = (0.5, 1.0)
_MAX_READ_DELAY = 2
_MAX_READ_HOLD = 3600
_READ_HOLD_CAPPED = 'Retry-After 超过 3600 秒，已按上限暂停。'


class QianchuanReadError(RuntimeError):
    def __init__(self, message, business_code=None, *, http_status=None, retry_after=None, service_unavailable=False):
        self.business_code = business_code
        self.http_status = http_status
        self.category = classify_api_error(business_code, http_status, unavailable=service_unavailable)
        self.rate_limited = self.category == 'rate_limit'
        # Existing roster callers use this field to stop a denied scan.
        self.permission_denied = self.category in ('auth', 'permission', 'forbidden')
        self.service_unavailable = self.category == 'service'
        self.retry_after = retry_after
        self.action = API_RECOVERY[self.category][1]
        if business_code is not None or http_status is not None or self.service_unavailable:
            message = message.rstrip('。') + '。' + self.action
        super().__init__(message)


class WriteOutcomeUnknown(QianchuanReadError):
    code = 'write_outcome_unknown'
    write_state = 'unknown'
    next_action = 'reconcile'
    retryable = False

    def __init__(self, *, business_code=None, http_status=None):
        message = '结果未知，需查回执。请先查询官方回执，再决定下一步。'
        super().__init__(message)
        self.business_code = business_code
        self.http_status = http_status
        self.action = '请先查询官方回执，再决定下一步。'
        self.detail = dict(code=self.code, write_state=self.write_state, next_action=self.next_action,
                           retryable=self.retryable, business_code=business_code, http_status=http_status,
                           message=message)


# 改编自 suimi8/douyin-console@4402d76 console/http.py，已获作者授权
class _AccountReadGate:
    def __init__(self):
        self.lock = threading.Lock()
        self.last_start = None
        self.holds = {}


def _retry_after(headers):
    value = (headers.get('Retry-After') if headers else None) or ''
    value = value.strip()
    if re.fullmatch(r'[0-9]+', value):
        value = value.lstrip('0')
        if len(value) > 128:
            # Preserve the over-limit signal without converting an unbounded integer.
            return _MAX_READ_HOLD + 1
        return int(value or '0')
    if not value or len(value) > 128:
        return None
    try:
        deadline = parsedate_to_datetime(value)
        if deadline.tzinfo:
            return max(0, math.ceil(deadline.timestamp() - time.time()))
    except (ValueError, TypeError, OverflowError, OSError):
        pass
    return None


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _id(value):
    if isinstance(value, (str, int)) and re.fullmatch(r"[1-9][0-9]*", str(value)):
        return str(value)
    raise QianchuanReadError("接口未返回有效 ID")


def _opt(value):
    return None if value in (None, 0, "0", "") else _id(value)


def _bool(value):
    return value if isinstance(value, bool) else None


def _result(scope):
    return {"items": [], "complete": True, "warnings": [], "scope": scope}


def _warn(result, warning):
    result["complete"] = False
    if warning not in result["warnings"]:
        result["warnings"].append(warning)


def _list(value):
    if not isinstance(value, list) or not all(isinstance(item, dict) for item in value):
        raise QianchuanReadError("接口列表缺失或结构无效")
    return value


def _product(row):
    pid = _id(row.get("id"))
    return {"id": pid, "name": row.get("name") or pid, "stock": row.get("stock_num"),
            "eligible": None, "is_channel": True if _opt(row.get("channel_id")) else None,
            "image": row.get("img"), "reasons": row.get("gray_reason") or [],
            "channel_id": _opt(row.get("channel_id")), "channel_type": row.get("channel_type"),
            "main_product_id": None}


def _account(row, pid):
    info = row.get("aweme_user_info") or {}
    aid = _id(info.get("aweme_id"))
    bound = (row.get("product_info") or {}).get("product_id")
    if bound is not None and _id(bound) != pid:
        raise QianchuanReadError("抖音号响应与查询的商品不符")
    limits = row.get("product_uni_prom_limit_info") or {}
    auth = _bool(row.get("has_authorized"))
    status = row.get("multi_aweme_uni_prom_auth_status")
    if status == "NO_AUTH":
        auth = False
    elif status == "APPROVED" and auth is None:
        auth = True
    disabled = _bool(row.get("is_product_uni_prom_disabled"))
    occupied = _bool(limits.get("is_roi2group_created"))
    limited = _bool(limits.get("is_roi2delivery_limit"))
    reasons = row.get("product_disable_reasons") or []
    if "IS_ROI2_GROUP_CREATED" in reasons:
        occupied = True
    eligible = None
    if auth is False or disabled is True or occupied is True or limited is True or reasons:
        eligible = False
    elif auth is True and disabled is False:
        eligible = True
    return {"id": aid, "name": info.get("aweme_name") or aid, "show_id": info.get("aweme_show_id"),
            "mall": _bool((row.get("product_uni_prom_info") or {}).get("is_allow_mall")),
            "authorized": auth, "eligible": eligible, "occupied": occupied, "limited": limited,
            "reasons": reasons, "auth_types": row.get("auth_types") or []}


class QianchuanRead:
    BASE = "https://api.oceanengine.com/open_api/v1.0/qianchuan/"
    PAGE_SIZE = 50
    MAX_PAGES = 10000

    def __init__(self, token, advertiser_id):
        if not isinstance(token, str) or not token.strip() or not token.strip().isascii() or any(
                c.isspace() or not c.isprintable() for c in token.strip()):
            raise QianchuanReadError("请填写有效的 Access-Token")
        self._token = token.strip()
        self.advertiser_id = _id(advertiser_id)
        self._opener = build_opener(_NoRedirect())
        with _ACCOUNT_LOCK:
            gate = _ACCOUNT_GATES.get(self.advertiser_id)
            if gate is None:
                gate = _ACCOUNT_GATES[self.advertiser_id] = _AccountReadGate()
            self._read_gate = gate
        self._lookup_details = {}
        self._detail_retry_at = 0

    def request(self, path, params, method="GET"):
        """Return API data dict. No redirects, write retries or token logging."""
        path = path.removeprefix("/open_api/v1.0/qianchuan/").removeprefix("/qianchuan/").strip("/")
        if not re.fullmatch(r"[a-z0-9_]+(?:/[a-z0-9_]+)*", path) or method not in ("GET", "POST"):
            raise QianchuanReadError("接口路径或方法无效")
        url = self.BASE + path + "/"
        headers = {"Access-Token": self._token, "Accept": "application/json"}
        body = None
        if method == "GET":
            query = {k: json.dumps(v, ensure_ascii=False, separators=(",", ":"))
                     if isinstance(v, (bool, dict, list)) else v for k, v in params.items() if v is not None}
            url += "?" + urlencode(query)
        else:
            body = json.dumps(params, allow_nan=False).encode("utf-8")
            headers["Content-Type"] = "application/json"
        request = Request(url, data=body, headers=headers, method=method)
        if method != 'GET':
            return self._response(request, path)
        return self._read_with_retry(request, path)

    # 改编自 suimi8/douyin-console@4402d76 console/http.py，已获作者授权
    def _read_with_retry(self, request, path):
        gate = self._read_gate
        with gate.lock:
            now = time.monotonic()
            for key in (None, path):
                previous = gate.holds.get(key)
                if previous:
                    until, code, http, unavailable, capped = previous
                    remaining = math.ceil(until - now)
                    if remaining > 0:
                        message = f'已暂停读取，{remaining} 秒后可重试。'
                        if capped:
                            message += _READ_HOLD_CAPPED
                        raise QianchuanReadError(message, code,
                                                 http_status=http, retry_after=remaining,
                                                 service_unavailable=unavailable)
                    del gate.holds[key]
            for backoff in (*_READ_BACKOFF, None):
                if gate.last_start is not None:
                    delay = _READ_INTERVAL - (time.monotonic() - gate.last_start)
                    if delay > 0:
                        time.sleep(delay)
                try:
                    with _READ_SLOTS:
                        gate.last_start = time.monotonic()
                        return self._response(request, path)
                except QianchuanReadError as exc:
                    transient = exc.rate_limited or exc.service_unavailable
                    retryable = exc.rate_limited or (exc.service_unavailable and
                        exc.http_status in (None, 408, 500, 502, 503, 504))
                    if retryable and backoff is not None:
                        delay = max(backoff, exc.retry_after or 0)
                        if delay <= _MAX_READ_DELAY:
                            time.sleep(delay)
                            continue
                    if transient or exc.permission_denied:
                        key = None if exc.rate_limited else path
                        retry_after = exc.retry_after or 0
                        capped = retry_after > _MAX_READ_HOLD
                        until = time.monotonic() + max(30, min(retry_after, _MAX_READ_HOLD))
                        gate.holds[key] = (until, exc.business_code, exc.http_status, exc.service_unavailable, capped)
                        if capped:
                            exc.retry_after = _MAX_READ_HOLD
                            exc.args = (str(exc) + _READ_HOLD_CAPPED,)
                    raise

    def _response(self, request, path):
        write = request.get_method() == 'POST'
        try:
            with self._opener.open(request, timeout=20) as response:
                retry_after = _retry_after(getattr(response, 'headers', None))
                envelope = json.load(response)
        except HTTPError as exc:
            try:
                if write and exc.code in (408, 504):
                    raise WriteOutcomeUnknown(http_status=exc.code) from None
                code = None
                try:
                    payload = json.loads(exc.read(65536))
                    if isinstance(payload, dict) and type(payload.get('code')) is int:
                        code = payload['code'] or None
                except (OSError, HTTPException, ValueError):
                    pass
                if write and code == 50000:
                    raise WriteOutcomeUnknown(business_code=code, http_status=exc.code) from None
                label = f'千川 HTTP {exc.code}（{path}）'
                if code is not None:
                    label += f'，平台错误码 {code}'
                if write and exc.code >= 500:
                    code = None  # A gateway failure cannot establish that the write was rejected.
                raise QianchuanReadError(label, code, http_status=exc.code,
                                         retry_after=_retry_after(exc.headers)) from None
            finally:
                exc.close()
        except (OSError, HTTPException) as exc:
            cause = exc.reason if isinstance(exc, URLError) else exc
            if write and (isinstance(cause, TimeoutError) or
                          isinstance(cause, OSError) and cause.errno in (errno.ETIMEDOUT, 10060)):
                raise WriteOutcomeUnknown() from None
            raise QianchuanReadError(f"千川接口暂时无法连接（{path}）", service_unavailable=True) from None
        except (UnicodeError, ValueError):
            raise QianchuanReadError(f"千川连接或响应无效（{path}）") from None
        if not isinstance(envelope, dict) or type(envelope.get("code")) is not int:
            raise QianchuanReadError(f"千川响应缺少状态码（{path}）")
        if envelope["code"] != 0:
            if write and envelope["code"] == 50000:
                raise WriteOutcomeUnknown(business_code=50000) from None
            code = envelope["code"]
            message = API_RECOVERY[classify_api_error(code)][0]
            raise QianchuanReadError(f"千川 {code}（{path}） {message}", code,
                                     retry_after=retry_after)
        if not isinstance(envelope.get("data"), dict):
            raise QianchuanReadError(f"千川响应缺少数据（{path}）")
        return envelope["data"]

    def validate(self):
        data = self.request("advertiser/type/get", {"advertiser_ids": [int(self.advertiser_id)]})
        for row in _list(data.get("list")):
            if _id(row.get("advertiser_id")) == self.advertiser_id:
                return {"id": self.advertiser_id, "ecp_type": row.get("ecp_type"),
                        "shop_business_type": row.get("shop_business_type")}
        raise QianchuanReadError("接口未返回所填千川账户，请检查账户授权")

    def validate_account_access(self):
        """Verify an unlisted advertiser using one read scoped to that advertiser."""
        data = self.request("aweme/authorized/get", {
            "advertiser_id": int(self.advertiser_id), "page": 1, "page_size": 10,
            "filtering": {"marketing_goal": "VIDEO_PROM_GOODS"},
        })
        _list(data.get("aweme_id_list"))

    def _pages(self, scope, path, params, key, convert, mode="number"):
        result = _result(scope)
        seen, cursors = set(), set()
        cursor, expected = None, None
        params = dict(params, advertiser_id=int(self.advertiser_id))
        try:
            for page in range(1, self.MAX_PAGES + 1):
                pagination = {"page": page, "page_size": self.PAGE_SIZE}
                if mode == "nested":
                    args = {"page_params": pagination}
                elif mode == "cursor":
                    args = {"cursor": cursor or 0, "count": min(20, self.PAGE_SIZE)}
                else:
                    args = pagination
                    if mode == "catalog":
                        args["page_size"] = min(30, self.PAGE_SIZE)
                data = self.request(path, {**params, **args})
                rows = _list(data.get(key))
                meta = data.get("pagination" if mode == "nested" else "page_info")
                if not isinstance(meta, dict):
                    raise QianchuanReadError("缺少分页信息")
                if meta.get("page") is not None and meta["page"] != page:
                    raise QianchuanReadError("分页页码与请求不符")
                for row in rows:
                    item = convert(row)
                    if item["id"] in seen:
                        _warn(result, "翻页出现重复 ID，结果已去重，请重新扫描")
                    else:
                        seen.add(item["id"])
                        result["items"].append(item)
                total = meta.get("total_num", meta.get("total_number"))
                if total is not None:
                    if type(total) is not int or total < 0 or expected is not None and total != expected:
                        raise QianchuanReadError("分页返回的总数无效或已改变")
                    expected = total
                last = meta.get("total_page")
                if mode == "cursor":
                    more = meta.get("has_more")
                    if more not in (0, 1):
                        raise QianchuanReadError("接口未确认视频游标是否结束")
                    done = not more
                elif type(last) is int and last >= 0:
                    done = page >= last
                elif total is not None:
                    done = len(seen) >= total
                else:
                    raise QianchuanReadError("缺少可核对的分页总数")
                if done:
                    if expected is not None and len(seen) != expected:
                        raise QianchuanReadError("返回数量与分页总数不一致")
                    return result
                if not rows and mode != "cursor":
                    raise QianchuanReadError("分页尚未结束，接口返回空页")
                next_cursor = meta.get("cursor")
                if mode == "cursor":
                    if type(next_cursor) is not int or next_cursor <= 0 or next_cursor in cursors:
                        raise QianchuanReadError("游标缺失或重复")
                    cursor = next_cursor
                    cursors.add(cursor)
            raise QianchuanReadError("分页超过读取上限")
        except (QianchuanReadError, AttributeError, TypeError, ValueError) as exc:
            _warn(result, f"{scope}读取不完整：{exc}")
            if getattr(exc, "rate_limited", False):
                result["rate_limited"] = True
            if getattr(exc, "permission_denied", False):
                result["permission_denied"] = True
            if getattr(exc, "service_unavailable", False):
                result["service_unavailable"] = True
            if getattr(exc, "retry_after", None) is not None:
                result["retry_after"] = exc.retry_after
        return result

    def catalog(self):
        # Current PC docs require aweme_id for merchants with bound authors.
        # ALL uses numbered pages (10/20/30); cursor belongs to other tabs.
        authors = self._pages("投放账户已授权抖音号", "aweme/authorized/get",
                              {"filtering": {"marketing_goal": "VIDEO_PROM_GOODS"}},
                              "aweme_id_list", lambda r: {"id": _id(r.get("aweme_id"))})
        result = _result("千川账户乘方创编商品")
        for warning in authors["warnings"]:
            _warn(result, warning)
        author_ids = [row["id"] for row in authors["items"]]
        if not author_ids and not authors["complete"]:
            return result

        def fetch(aid, eligible_only):
            params = {"is_overall_marketing": True, "platfrom": "QIANCHUAN",
                      "filtering": {"tab": "ALL", "filter_not_delivery_product": eligible_only}}
            if aid is not None:
                params["aweme_id"] = int(aid)
            return self._pages("千川账户乘方创编商品", "uni_promotion/product/get",
                               params, "product_list", _product, "catalog")

        by_id = {}
        for aid in author_ids or [None]:
            all_goods = fetch(aid, False)
            eligible = fetch(aid, True) if all_goods["complete"] and all_goods["items"] else _result("可投商品")
            for warning in all_goods["warnings"] + eligible["warnings"]:
                _warn(result, f"{aid or '无号'} · {warning}")
            allowed = {row["id"] for row in eligible["items"]}
            if allowed - {row["id"] for row in all_goods["items"]}:
                _warn(result, "可投商品在两次查询之间已变更")
            for row in all_goods["items"]:
                base = by_id.setdefault(row["id"], dict(row, eligible=False, author_ids=[], channels=[]))
                if aid is not None:
                    base["author_ids"].append(aid)
                if row["channel_id"]:
                    base["channel_id"] = row["channel_id"]
                    base["channel_type"] = row["channel_type"]
                    base["is_channel"] = True
                    base["channels"].append({"account_id": aid, "channel_id": row["channel_id"],
                                             "channel_type": row["channel_type"]})
                base["eligible"] |= row["id"] in allowed
        result["items"] = list(by_id.values())
        if not result["complete"]:
            for row in result["items"]:
                if not row["eligible"]:
                    row["eligible"] = None
        return result

    def accounts(self, product_id):
        pid = _id(product_id)
        return self._pages("商品可选抖音号", "overall_aweme/list",
                           {"filter": {"product_id": int(pid), "filter_can_apply": False}},
                           "bind_aweme_user_infos", lambda row: _account(row, pid), "nested")

    def videos(self, product_id, account_id):
        pid, aid = _id(product_id), _id(account_id)

        def convert(row):
            item_id = _id(row.get("aweme_item_id"))
            flag = row.get("is_recommend")
            return {"id": item_id, "name": row.get("title") or item_id, "product_id": pid,
                    "account_id": aid, "recommended": bool(flag) if type(flag) is int and flag in (0, 1) else None,
                    "eligible": None,
                    "image_mode": row.get("image_mode"), "material_id": _opt(row.get("material_id"))}
        result = self._pages("对应商品的主页视频", "file/video/aweme/get",
                           {"aweme_id": int(aid), "filtering": {"product_id": int(pid)}},
                           "video_list", convert, "cursor")
        # Recommendation is independent from permission to submit a native item.
        # The create API ultimately validates the submitted selection.
        recognized = []
        for item in result["items"]:
            if item["image_mode"] in {"VIDEO_LARGE", "VIDEO_VERTICAL"}:
                recognized.append(item)
            else:
                _warn(result, "部分主页作品的视频类型无法确认")
        result["items"] = recognized
        return result

    def _plan_list(self, scene, bid, product=None):
        filters = {"status": "ALL_INCLUDE_DELETED", "having_cost": "ALL", "smart_bid_type": bid}
        if product:
            filters.update(search_keyword_type="PRODUCT", search_keyword=product)
        return self._pages(scene, "uni_promotion/list", {
            "marketing_goal": "VIDEO_PROM_GOODS", "adlab_scene": scene, "filtering": filters},
            "ad_list", lambda row: self._summary(row, scene))

    def plans(self, *, lookup_products=None, refresh_details=False, single_product_only=False):
        """All statuses, all bid modes, no create-date or report-window filter."""
        result = _result("当前千川账户全域及乘方商品计划")
        result.update(window=None, history_complete=False)
        by_id, groups = {}, {}
        lookup = lookup_products is not None
        focus = lookup_products[0] if lookup and len(lookup_products)==1 else None
        if single_product_only and (not isinstance(focus,str) or not re.fullmatch(r'[1-9][0-9]{5,19}',focus)):
            raise ValueError('提交前核对需要一个完整商品 ID。')
        query_error = ''
        list_limited = False
        for scene in ("OVERALL_PROJECT", "UNI_PROJECT"):
            for bid in ("SMART_BID_CUSTOM", "SMART_BID_CONSERVATIVE"):
                if list_limited or query_error:
                    break
                page = self._plan_list(scene, bid, focus)
                list_limited = bool(page.get("rate_limited"))
                if single_product_only and not page['complete']:
                    query_error=next(iter(page['warnings']),'本商品的计划列表请求未完成。')
                for warning in page["warnings"]:
                    _warn(result, f"{bid} · {warning}")
                for plan in page["items"]:
                    if not self._deleted(plan):
                        groups.setdefault(plan["id"], set()).add((scene,bid))
                    previous = by_id.get(plan["id"])
                    # Ignore retired copies of upgraded ads and expand current detail once.
                    priority = (not self._deleted(plan), plan["scene"] == "OVERALL_PROJECT")
                    if previous is None or priority > previous[0]:
                        by_id[plan["id"]] = priority, plan
        result["index_complete"] = result["complete"]
        account_cache, deleted, unresolved = {}, [], {}
        detail_limited = lookup and time.monotonic() < self._detail_retry_at
        if lookup:
            self._lookup_details = {k:v for k,v in self._lookup_details.items() if v[0] > time.monotonic()}
        for _, plan in by_id.values():
            if not self._deleted(plan):
                stamp = plan['modify_time'] if isinstance(plan['modify_time'],(str,int)) else None
                signature = (plan['id'],stamp,plan['scene'],plan['status'],plan['opt_status'],tuple(plan['products']))
                cached = self._lookup_details.get(signature) if lookup and not single_product_only and not refresh_details and plan['modify_time'] else None
                if cached:
                    plan = dict(cached[1])
                elif not detail_limited and not query_error:
                    try:
                        self._expand(plan, account_cache, focus_product=focus if single_product_only else None)
                        if single_product_only and focus in account_cache and not account_cache[focus]['complete']:
                            roster=account_cache[focus]
                            query_error=next(iter(roster['warnings']),'本商品的抖音号名册未能核实。')
                            _warn(result,query_error)
                        if single_product_only and not self._deleted(plan) and not plan['whole_shop'] and focus not in plan['products']:
                            query_error=f'计划 {plan["id"]} 的明细与本次商品 ID 搜索不一致。'
                            _warn(result,query_error)
                        if lookup and not single_product_only and signature[1] and plan["detail_complete"] and not plan["coverage_warnings"]:
                            self._lookup_details[signature] = (time.monotonic()+120, dict(plan))
                    except (QianchuanReadError, AttributeError, ValueError, TypeError) as exc:
                        _warn(result, f"计划 {plan['id']} 详情不完整：{exc}")
                        if getattr(exc, "rate_limited", False):
                            detail_limited = True
                            self._detail_retry_at = time.monotonic()+max(30, getattr(exc, 'retry_after', None) or 0)
                        if single_product_only:
                            query_error=f'本商品的计划 {plan["id"]} 详情未能核实。{exc}'
                if not plan['detail_complete'] and not self._deleted(plan):
                    unresolved[plan['id']] = plan
            (deleted if self._deleted(plan) else result["items"]).append(plan)
        if unresolved and detail_limited:
            _warn(result, f'计划详情接口限流，{len(unresolved)} 条计划详情尚未核实。')
        if query_error:
            result.update(exact_search_error=query_error,index_complete=False)
        roster_limited=single_product_only and account_cache.get(focus,{}).get('rate_limited',False)
        result['rate_limited'] = list_limited or bool(unresolved and detail_limited) or roster_limited
        if lookup and unresolved and not focus and result['index_complete']:
            self._scope_unread_plans(lookup_products, by_id, groups, unresolved, result)
        result["history_complete"] = result["complete"]
        result["deleted_items"] = deleted
        return result

    def _scope_unread_plans(self, products, index, groups, unread, result):
        # A partial product_info array cannot prove absence. Ask the plan list
        # for the exact product in each affected scene/bid group before ruling it out.
        possible = {pid:set(products) for pid in unread}
        changed = set()
        for product in products:
            candidates = {pid for pid,plan in unread.items()
                          if product not in plan['products'] and not plan.get('whole_shop')}
            relevant_groups = {g for pid in candidates for g in groups.get(pid, ())}
            absent = {}
            for group in sorted(relevant_groups):
                page = self._plan_list(*group, product)
                if not page['complete']:
                    _warn(result, '部分商品的计划列表未能按 ID 核实。')
                    for warning in page['warnings']:
                        _warn(result, warning)
                    if page.get('rate_limited'):
                        result['rate_limited'] = True
                    break
                found = {p['id'] for p in page['items'] if not self._deleted(p)}
                if any(pid not in index or self._deleted(index[pid][1]) or
                       index[pid][1]['detail_complete'] and not index[pid][1]['whole_shop'] and
                       product not in index[pid][1]['products'] for pid in found):
                    changed.add(product)
                absent[group] = candidates - found
            for pid in candidates:
                if groups.get(pid) and all(pid in absent.get(g, ()) for g in groups[pid]):
                    possible[pid].discard(product)
            if len(absent) != len(relevant_groups):
                break
        for pid, plan in unread.items():
            plan['lookup_product_ids'] = sorted(possible[pid])
        result['changed_product_ids'] = sorted(changed)

    @staticmethod
    def _deleted(plan):
        return any(plan.get(key) in {"DELETE", "DELETED"} for key in ("status", "opt_status"))

    @staticmethod
    def _summary(row, scene):
        info = row.get("ad_info") or {}
        plan_id = _id(info.get("id"))
        scene = info.get("adlab_scene") or scene
        pids = [_id(p.get("product_id")) for p in _list(row.get("product_info", []))]
        return {"id": plan_id, "name": info.get("name") or plan_id, "scene": scene, "plan_type": scene,
                "marketing_goal": "VIDEO_PROM_GOODS", "status": info.get("status"),
                "smart_bid_type": info.get("smart_bid_type"), "deep_external_action": info.get("deep_external_action"),
                "marketing_services_mode": info.get("marketing_services_mode"), "roi_cost_items": [],
                "opt_status": info.get("opt_status"), "budget": info.get("budget"),
                "roi": info.get("roi2_goal"), "products": list(dict.fromkeys(pids)), "accounts": [],
                "coverage": [], "whole_shop": None, "shop_id": None, "detail_complete": False,
                "modify_time": info.get("modify_time"), "coverage_complete": False, "coverage_warnings": []}

    def _expand(self, plan, account_cache, *, focus_product=None):
        detail = self.request("uni_promotion/ad/detail", {"advertiser_id": int(self.advertiser_id),
                                                          "ad_id": int(plan["id"])})
        if _id(detail.get("ad_id")) != plan["id"]:
            raise QianchuanReadError("详情计划 ID 不匹配")
        if type(detail.get("adlab_scene")) is int and detail["adlab_scene"] in (0, 1):
            plan["scene"] = plan["plan_type"] = ("UNI_PROJECT", "OVERALL_PROJECT")[detail["adlab_scene"]]
        delivery = detail.get("delivery_setting") or {}
        pids, aids, pairs = dict.fromkeys(plan["products"]), {}, set()
        plan["shop_id"] = _opt(detail.get("uni_prom_shop_id"))
        plan["whole_shop"] = bool(plan["shop_id"])
        for row in _list(detail.get("product_infos", [])):
            pids[_id(row.get("product_id"))] = None
        top_aid = _opt(detail.get("aweme_id"))
        if top_aid:
            aids[top_aid] = None
        for row in _list(detail.get("aweme_infos", [])):
            aids[_id(row.get("aweme_uid"))] = None
        for row in _list(detail.get("multi_product_creative_list", [])):
            pid, aid = _opt(row.get("product_id")), _opt(row.get("aweme_uid"))
            if pid:
                pids[pid] = None
            if aid:
                aids[aid] = None
            if pid and aid:
                pairs.add((pid, aid))
        if len(aids) == 1 or len(pids) == 1:
            pairs.update((pid, aid) for pid in pids for aid in aids)
        plan.update(products=list(pids), accounts=list(aids), budget=delivery.get("budget", plan["budget"]),
                    roi=delivery.get("roi2_goal", plan["roi"]), modify_time=detail.get("modify_time", plan["modify_time"]),
                    status=detail.get("status", plan["status"]), opt_status=detail.get("opt_status", plan["opt_status"]))
        for key in ("smart_bid_type", "deep_external_action"):
            plan[key] = delivery.get(key) or plan[key]
        plan["roi_cost_items"] = delivery.get("overall_roi_cost_items") or []
        plan["commission_switch"] = delivery.get("alliance_commision_switch")
        plan["star_material_switch"] = delivery.get("star_task_material_switch")
        if self._deleted(plan):
            return
        plan["auto_aweme_material"] = delivery.get("auto_aweme_material")
        if delivery.get("no_aweme_id") is True:
            plan["coverage"] = [{"product_id": pid, "account_id": None, "mall": True} for pid in pids]
        else:
            plan["account_profiles"] = {}
            for pid, aid in sorted(pairs):
                if focus_product and pid!=focus_product:
                    continue
                if pid not in account_cache:
                    account_cache[pid] = self.accounts(pid)
                batch = account_cache[pid]
                if not batch["complete"]:
                    plan["coverage_warnings"].extend(w for w in batch["warnings"] if w not in plan["coverage_warnings"])
                account = next((a for a in batch["items"] if a["id"] == aid), None)
                if account:
                    plan["account_profiles"][aid] = {"id":aid,"handle":account.get("show_id") or "",
                                                     "name":account.get("name") or ""}
                plan["coverage"].append({"product_id": pid, "account_id": aid,
                                         "mall": account["mall"] if account else None})
            assigned = {row["product_id"] for row in plan["coverage"]}
            plan["coverage"].extend({"product_id": pid, "account_id": None, "mall": None}
                                    for pid in pids if pid not in assigned)
        if not pids and not plan["whole_shop"]:
            raise QianchuanReadError("缺少计划商品关系")
        plan["detail_complete"] = True
        plan["coverage_complete"] = (not plan["whole_shop"] and not plan["coverage_warnings"]
                                     and all(pair["mall"] is not None for pair in plan["coverage"]))

