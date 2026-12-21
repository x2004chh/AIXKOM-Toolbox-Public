"""Read authorized Ocean Engine roots and expand their Qianchuan advertising accounts."""
import http.client
import json
import re
import time
from urllib.parse import urlencode


_ROOTS = '/open_api/oauth2/advertiser/get/'
_STANDARD_V3 = '/open_api/v3.0/customer_center/account/list/'
_STANDARD = '/open_api/2/customer_center/advertiser/list/'
_EBP = '/open_api/v3.0/ebp/advertiser_all/list/'
_TEAM = '/open_api/2/ebp/advertiser/list/'
_TREE = '/open_api/2/ebp/level/get/'
_SHOP = '/open_api/v1.0/qianchuan/shop/advertiser/list/'
_AGENT = '/open_api/2/agent/advertiser/select/'
_DEFAULT_HOST = 'api.oceanengine.com'
_PAGE_SIZE = 100
_MAX_BODY = 8 * 1024 * 1024
_MAX_REQUESTS = 1000
_MAX_ACCOUNTS = 100000
_MAX_SECONDS = 300
_STANDARD_ROLES = {'CUSTOMER_ADMIN', 'CUSTOMER_OPERATOR'}
_ENTERPRISE_ROLES = {'PLATFORM_ROLE_ENTERPRISE_BP_ADMIN', 'PLATFORM_ROLE_ENTERPRISE_BP_OPERATOR',
                     'PLATFORM_ROLE_ENTERPRISE_BP_CUSTOM'}


class AccountReadError(ValueError):
    """Contains a safe local description and, if available, the platform error code."""
    def __init__(self, message, code=None):
        super().__init__(message)
        self.code = code


class TokenInvalid(AccountReadError):
    pass


class ReadLimit(AccountReadError):
    """Retain the verified prefix; starting another full listing cannot resolve this limit."""


def token_invalid_code(code):
    """These are the documented access-token failures, distinct from refresh-token and permission errors."""
    return type(code) is int and code in {40102, 40104}


def _request(path, params, token):
    host = 'ad.oceanengine.com' if path in {_STANDARD, _AGENT} else _DEFAULT_HOST
    conn = http.client.HTTPSConnection(host, timeout=12)
    try:
        query = {key: json.dumps(val, separators=(',', ':')) if isinstance(val, (dict, list)) else val
                 for key, val in params.items()}
        conn.request('GET', path + '?' + urlencode(query), headers={'Access-Token': token, 'Accept': 'application/json'})
        response = conn.getresponse()
        raw = response.read(_MAX_BODY + 1)
        if len(raw) > _MAX_BODY:
            raise AccountReadError('账户列表超过单次响应上限')
        try:
            result = json.loads(raw)
        except ValueError:
            result = None
        if isinstance(result, dict) and token_invalid_code(result.get('code')):
            raise TokenInvalid('千川访问令牌已失效，请重新授权', result['code'])
        if response.status != 200:
            raise AccountReadError('官方接口返回 HTTP ' + str(response.status), response.status)
        if not isinstance(result, dict) or type(result.get('code')) is not int:
            raise AccountReadError('官方账户响应结构不完整')
        if result['code'] != 0:
            raise AccountReadError('官方账户接口返回错误码 ' + str(result['code']), result['code'])
        if not isinstance(result.get('data'), dict):
            raise AccountReadError('官方响应缺少账户数据')
        return result['data']
    except (OSError, http.client.HTTPException):
        raise AccountReadError('账户接口连接失败，请检查网络') from None
    except (ValueError, TypeError) as e:
        if isinstance(e, AccountReadError):
            raise
        raise AccountReadError('无法读取官方账户数据') from None
    finally:
        conn.close()


def _account_id(value):
    if isinstance(value, (str, int)) and re.fullmatch('[1-9][0-9]{0,18}', str(value)) and int(value) < 2**63:
        return str(value)
    raise AccountReadError('账户记录缺少完整数字 ID')


def _rows(value):
    if not isinstance(value, list):
        raise AccountReadError('账户明细列表缺失')
    return value


def _page_rows(get, path, params, field, cap=None):
    page, seen, advertised, expected_pages = 1, 0, None, None
    while True:
        result = get(path, {**params, 'page': page, 'page_size': _PAGE_SIZE})
        info = result.get('page_info')
        if not isinstance(info, dict):
            raise AccountReadError('官方未返回账户分页')
        total = info.get('total_number')
        pages = info.get('total_page')
        if (type(info.get('page')) is not int or info['page'] != page or type(total) is not int or total < 0
                or type(pages) is not int or pages < 0 or (advertised is not None and total != advertised)
                or (expected_pages is not None and pages != expected_pages)):
            raise AccountReadError('账户分页或总数发生变化')
        rows = result.get(field)
        if path == _SHOP:
            # Both ID-only list and named adv_id_list are documented; keep all IDs when both are present.
            plain = result.get('list')
            named = result.get('adv_id_list')
            if not isinstance(plain, list) and not isinstance(named, list):
                raise AccountReadError('缺少店铺投放账户明细')
            joined = {}
            for item in _rows(plain or []):
                joined[_account_id(item)] = {'adv_id': item}
            for item in _rows(named or []):
                if not isinstance(item, dict):
                    raise AccountReadError('店铺投放户明细结构无效')
                joined[_account_id(item.get('adv_id'))] = item
            rows = list(joined.values())
        for row in _rows(rows):
            if not isinstance(row, dict):
                raise AccountReadError('投放账户明细结构无效')
            yield row
        seen += len(rows)
        if cap and seen >= cap and total >= cap:
            raise ReadLimit('工作台在线列表达到一万户上限')
        if page >= pages:
            if seen != total or (total and page != pages):
                raise AccountReadError('投放账户明细与官方分页总数不符')
            return
        if not rows or seen >= total:
            raise AccountReadError('账户分页提前结束')
        advertised = total
        expected_pages = pages
        page += 1


def _enterprise(get, root):
    params = {'enterprise_organization_id': root, 'account_type': 'QIANCHUAN', 'query_type': 'TRAVERSE'}
    cursors = set()
    seen_ids = set()
    while True:
        result = get(_EBP, params)
        for row in _rows(result.get('accounts')):
            if not isinstance(row, dict):
                raise AccountReadError('团队投放账户结构无效')
            aid = _account_id(row.get('account_id'))
            if aid in seen_ids:
                raise AccountReadError('升级版工作台游标返回了重复账户')
            seen_ids.add(aid)
            yield aid, row.get('name')
        # The optional response cursor may be omitted on the last page.
        cursor = result.get('cursor')
        if cursor is None or cursor == '':
            return
        if not isinstance(cursor, str) or cursor in cursors or not result['accounts']:
            raise AccountReadError('团队账户游标未推进')
        cursors.add(cursor)
        params['cursor'] = cursor


def _teams(get, root):
    result = get(_TREE, {'enterprise_organization_id': root})
    remaining = list(_rows(result.get('sub_team')))
    seen = {root}
    while remaining:
        node = remaining.pop()
        if not isinstance(node, dict):
            raise AccountReadError('子团队结构无效')
        team = _account_id(node.get('team_id'))
        if team in seen:
            raise AccountReadError('子团队层级重复，请重新读取组织范围')
        seen.add(team)
        yield team
        children = node.get('sub_team')
        if children is not None:
            remaining.extend(_rows(children))


def _agent_accounts(get, root, companies):
    params = {'advertiser_id': root, 'count': 100}
    if companies is not None:
        restricted = []
        for company in _rows(companies):
            if not isinstance(company, dict):
                raise AccountReadError('代理商授权的客户范围缺少公司 ID')
            restricted.append(int(_account_id(company.get('customer_company_id'))))
        if restricted:
            params['company_ids'] = restricted
    seen, cursors = set(), set()
    expected_total = None
    while True:
        data = get(_AGENT, params)
        if data.get('account_source') not in (None, 'QIANCHUAN'):
            raise AccountReadError('代理商列表返回了其他平台的账户')
        rows = _rows(data.get('list'))
        for item in rows:
            aid = _account_id(item)
            if aid in seen:
                raise AccountReadError('代理商分页返回了重复投放户')
            seen.add(aid)
            yield aid
        info = data.get('cursor_page_info')
        if not isinstance(info, dict):
            raise AccountReadError('代理商账户游标分页信息缺失')
        total, more = info.get('total_number'), info.get('has_more')
        if (type(total) is not int or total < len(seen) or
                (expected_total is not None and expected_total != total) or
                type(more) not in (int, bool) or more not in (0, 1)):
            raise AccountReadError('代理商账户分页范围不完整')
        expected_total = total
        if not more:
            if len(seen) != total:
                raise AccountReadError('代理商投放户明细与官方总数不符')
            return
        cursor = info.get('cursor')
        if type(cursor) not in (str, int) or not str(cursor) or str(cursor) in cursors or not rows:
            raise AccountReadError('代理商账户分页游标未推进')
        cursors.add(str(cursor))
        params['cursor'] = str(cursor)


def discover(token, seed_ids=(), *, request=None, active=None):
    """Return identified advertisers, blocked root IDs, workspaces and completeness; never expose a credential."""
    request = request or _request
    deadline = time.monotonic() + _MAX_SECONDS
    requests_sent = 0
    stop_reason = ''

    def stop(message):
        nonlocal stop_reason
        stop_reason = message
        raise ReadLimit(message)

    def get(path, params):
        nonlocal requests_sent
        if active and not active():
            raise TokenInvalid('本次授权已取消或过期')
        if stop_reason:
            raise ReadLimit(stop_reason)
        if requests_sent >= _MAX_REQUESTS:
            stop('本次读取达到 ' + str(_MAX_REQUESTS) + ' 次请求，剩余账户未读全')
        if time.monotonic() >= deadline:
            stop('本次读取达到时间上限，剩余账户未读全')
        requests_sent += 1
        try:
            data = request(path, params, token)
        except AccountReadError as exc:
            if token_invalid_code(exc.code):
                raise TokenInvalid('千川访问令牌已失效，请重新授权', exc.code) from None
            raise
        if active and not active():
            raise TokenInvalid('本次授权已取消或过期')
        if not isinstance(data, dict):
            raise AccountReadError('官方账户数据结构不完整')
        return data

    warnings, records, blocked, revoked, roots, agent_companies = [], {}, set(), set(), {}, {}
    def partial(message):
        if message not in warnings:
            warnings.append(message)

    def add(aid, name, owner, status='listed'):
        aid = _account_id(aid)
        if aid not in records and len(records) >= _MAX_ACCOUNTS:
            stop('本次已读取 ' + str(_MAX_ACCOUNTS) + ' 个投放户，剩余账户未读全')
        item = records.setdefault(aid, {'id': aid, 'name': '', 'workspace_ids': [], 'source': status})
        if not item['name'] and isinstance(name, str):
            item['name'] = name[:256]
        if owner and owner not in item['workspace_ids']:
            item['workspace_ids'].append(owner)
        if status == 'listed':
            item['source'] = status

    def read_pages(path, params, field, owner, cap=None):
        ids = set()
        for row in _page_rows(get, path, params, field, cap):
            if path == _SHOP:
                aid, name = row.get('adv_id'), row.get('adv_name')
            elif path == _STANDARD:
                aid = row.get('advertiser_id') or row.get('account_id')
                name = row.get('advertiser_name') or row.get('account_name')
                if (row.get('advertiser_type') or row.get('account_type')) not in (None, 'QIANCHUAN'):
                    raise AccountReadError('普通工作台返回了其他平台的投放户')
            else:
                aid, name = row.get('account_id'), row.get('account_name')
                if row.get('account_type') not in (None, 'QIANCHUAN'):
                    raise AccountReadError('工作台返回了其他平台的投放户')
            aid = _account_id(aid)
            if aid in ids:
                raise AccountReadError('投放户分页返回了重复账户')
            ids.add(aid)
            add(aid, name, owner)
        return ids

    try:
        authorized = _rows(get(_ROOTS, {'access_token': token}).get('list'))
    except TokenInvalid:
        raise
    except AccountReadError as e:
        partial(str(e))
        authorized = []
    for row in authorized:
        if not isinstance(row, dict):
            partial('有授权记录结构不完整')
            continue
        role = row.get('account_role') or row.get('account_type') or row.get('advertiser_role')
        if not isinstance(role, str):
            role = ''
        try:
            rid = _account_id(row.get('account_id') or row.get('advertiser_id'))
        except AccountReadError:
            if role != 'PLATFORM_ROLE_AWEME':
                partial('有授权记录缺少账户 ID')
            continue
        name = row.get('account_name') or row.get('advertiser_name') or ''
        if row.get('is_valid') is False:
            blocked.add(rid)
            revoked.add(rid)
            continue
        if row.get('is_valid', True) is not True:
            blocked.add(rid)
            partial('有授权记录未能确认有效性')
            continue
        if role in ('ADVERTISER', 'QIANCHUAN'):
            try:
                add(rid, name, None, 'direct')
            except ReadLimit as exc:
                partial(str(exc))
                break
        elif role in _STANDARD_ROLES | _ENTERPRISE_ROLES | {'PLATFORM_ROLE_SHOP_ACCOUNT', 'PLATFORM_ROLE_QIANCHUAN_AGENT'}:
            blocked.add(rid)
            roots[rid] = {'id': rid, 'name': name if isinstance(name, str) else '', 'role': role}
            if role == 'PLATFORM_ROLE_QIANCHUAN_AGENT':
                agent_companies[rid] = row.get('company_list')
        elif role:
            blocked.add(rid)
            if role in ('AGENT', 'AGENT_SYSTEM_ACCOUNT', 'CHILD_AGENT', 'PLATFORM_ROLE_QIANCHUAN_AGENT') or 'BP_' in role:
                partial('有管理账户的下属投放户范围需要单独核验')
        else:
            blocked.add(rid)
            partial('有授权记录缺少账户类型')

    def fallback_allowed(error):
        return not isinstance(error, ReadLimit) and error.code not in (40100, 40110, 61002, 61003, 429, 50000)

    def standard(root_id):
        try:
            read_pages(_STANDARD_V3, {'account_id': root_id, 'filter': {'account_type': 'QIANCHUAN'}},
                       'accounts', root_id, 10000)
        except TokenInvalid:
            raise
        except AccountReadError as error:
            if not fallback_allowed(error):
                raise
            first_pass = {aid for aid, record in records.items() if root_id in record['workspace_ids']}
            confirmed = read_pages(_STANDARD, {'cc_account_id': root_id, 'account_source': 'QIANCHUAN'},
                                   'list', root_id, 10000)
            if first_pass - confirmed:
                partial('工作台 ' + root_id + ' 两次查询的投放户范围发生变化')

    def enterprise(root_id):
        traversed = set()
        try:
            for aid, name in _enterprise(get, root_id):
                add(aid, name, root_id)
                traversed.add(aid)
            return
        except TokenInvalid:
            raise
        except AccountReadError as error:
            if not fallback_allowed(error):
                raise
        confirmed = set()
        def read_team(team):
            try:
                confirmed.update(read_pages(_TEAM, {'enterprise_organization_id': team, 'account_source': 'QIANCHUAN'},
                                            'account_list', root_id, 10000))
            except TokenInvalid:
                raise
            except AccountReadError as exc:
                if stop_reason:
                    raise
                partial('团队 ' + team + ' 的直属投放户未读全：' + str(exc))
        read_team(root_id)
        try:
            for team in _teams(get, root_id):
                read_team(team)
        except TokenInvalid:
            raise
        except AccountReadError as exc:
            partial('工作台 ' + root_id + ' 的下级团队范围未读全：' + str(exc))
        if traversed - confirmed:
            partial('工作台 ' + root_id + ' 的两次查询未能确认同一投放户范围')

    for rid, root in roots.items():
        if stop_reason:
            break
        if rid in revoked:
            continue
        try:
            role = root['role']
            if role in _STANDARD_ROLES:
                standard(rid)
            elif role == 'PLATFORM_ROLE_SHOP_ACCOUNT':
                read_pages(_SHOP, {'shop_id': rid}, 'adv_id_list', rid)
            elif role == 'PLATFORM_ROLE_QIANCHUAN_AGENT':
                for aid in _agent_accounts(get, rid, agent_companies[rid]):
                    add(aid, '', rid)
            else:
                enterprise(rid)
        except TokenInvalid:
            raise
        except AccountReadError as e:
            partial('管理账户 ' + rid + ' 的投放户未读全：' + str(e))
    # Raw token-response IDs have no role. They are never treated as advertising accounts.
    if seed_ids and not authorized:
        partial('未确认授权记录的账户类型')
    advertisers = [item for key, item in records.items() if key not in blocked]
    return {'advertisers': advertisers, 'blocked_ids': sorted(blocked),
            'workspaces': [root for rid, root in roots.items() if rid not in revoked],
            'complete': not warnings, 'message': '；'.join(warnings)}
