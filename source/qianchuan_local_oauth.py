"""Desktop-only Ocean Engine authorization. The callback listener exists for one attempt."""
from __future__ import annotations

import http.client
import json
import math
import sqlite3
import re
import secrets
import socket
import ssl
import threading
import time
import webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit
from qianchuan_authorized_accounts import TokenInvalid, discover, token_invalid_code
from qianchuan_errors import API_RECOVERY, classify_api_error
from qianchuan_grant_store import GrantConflict, UnreadableGrant


_ADDRESS = ('127.0.0.1', 17645)
_HOST = '127.0.0.1:17645'
_PATH = '/oauth/qianchuan/callback'
REDIRECT_URI = 'http://' + _HOST + _PATH
_QC_HOST = 'qianchuan.jinritemai.com'
_QC_AUTH_PATH = '/openapi/qc/audit/oauth.html'
_DEFAULT_AUTH_URL = 'https://' + _QC_HOST + _QC_AUTH_PATH
_AUTH_PAGES = {
    (_QC_HOST, _QC_AUTH_PATH),
    ('open.oceanengine.com', '/qc/audit/oauth.html'),
    ('ad.oceanengine.com', '/openapi/qc/audit/oauth.html'),
    ('open.oceanengine.com', '/audit/oauth.html'),
    ('ad.oceanengine.com', '/openapi/audit/oauth.html'),
}
_ACCESS_PATH = '/open_api/oauth2/access_token/'
_MAX_BODY = 1024 * 1024


class OAuthError(ValueError):
    """Only locally authored, credential-free messages may be returned to the UI."""
    def __init__(self, message, *, detail=None):
        super().__init__(message)
        self.detail=detail


class GrantExpired(OAuthError):
    pass


def _token_failure(stage, payload, status, private):
    """Classify official text without passing the response, request or credentials to the UI."""
    code=payload.get('code') if type(payload.get('code')) is int else None
    reason=payload.get('message')
    reason=reason[:1200].casefold() if isinstance(reason,str) else ''
    api_category=classify_api_error(code,status)
    bad=r'(?:invalid|incorrect|expired|revoked|used|mismatch|does not match|not match|not exist|无效|失效|过期|已使用|被使用|使用过|不正确|错误|非法|不合法|不一致|不匹配|不存在|撤销)'
    join=r'[\s:：=_-]*(?:(?:is|has been|already|已被|已经|已|被|校验)[\s:：=_-]*){0,2}'
    def rejected(subject):
        return re.search('(?:'+subject+')'+join+bad+'|'+bad+join+'(?:'+subject+')',reason) is not None
    if api_category=='rate_limit':
        category='rate_limit'
        message='巨量开放平台暂时限制了令牌请求频率。'
        action='待平台限流结束后再重试。'
    elif api_category=='service':
        category='service'
        message='巨量开放平台暂未完成令牌请求。'
        action='稍后重试。'
    elif stage=='refresh' and code not in (None,0) and rejected(r'refresh[_ -]?token|刷新令牌|续期凭证'):
        category='refresh_expired'
        message='平台明确提示续期凭证失效。'
        action='在工具箱重新发起官方授权。'
    elif rejected(r'(?:app[_ -]?)?secret|应用密钥|密钥'):
        category='app_credentials'
        message='平台未通过应用密钥校验。'
        action='在巨量开放平台打开此应用详情，将同一应用的 App ID 和最新 App Secret 填入工具箱后重新授权。'
    elif rejected(r'redirect[_ -]?uri|回调地址'):
        category='redirect_uri'
        message='平台未通过回调地址校验。'
        action='将工具箱显示的完整回调地址与开放平台此应用登记的地址逐字核对，再重新授权。'
    elif rejected(r'auth[_ -]?code|授权码'):
        category='authorization_code'
        message='平台未接受本次授权码。'
        action='从工具箱重新打开官方授权页，在新打开的页面完成授权。'
    elif rejected(r'app[_ -]?id|应用编号'):
        category='app_id'
        message='平台未通过 App ID 校验。'
        action='核对工具箱的 App ID 与生成官方授权链接的应用是否一致。'
    elif re.search(r'ip.{0,15}(?:不在|未加入|未配置).{0,10}白名单|ip.{0,18}not (?:in|on).{0,12}(?:white|allow)list',reason):
        category='ip_allowlist'
        message='平台提示请求 IP 未获准访问。'
        action='在开放平台核对此应用的 IP 白名单。'
    elif api_category=='permission':
        category='permission'
        message='巨量开放平台拒绝了本次令牌请求。'
        action='在开放平台的应用详情核对应用状态及千川授权权限。具体限制可凭平台请求编号查询。'
    elif api_category in ('auth','forbidden','quota','invalid_input'):
        category=api_category
        message,action=API_RECOVERY[category]
    else:
        category='platform'
        message='巨量开放平台未完成本次令牌请求。'
        action='在开放平台核对此应用的授权记录。'
    rid=payload.get('request_id')
    # Typical Ocean Engine log IDs are hex strings. Never copy arbitrary provider text.
    sensitive=[s.casefold() for s in private if isinstance(s,str) and s]
    if isinstance(payload.get('data'),dict):
        sensitive.extend(v.casefold() for k,v in payload['data'].items()
                         if k in ('access_token','refresh_token','auth_code','secret','state') and isinstance(v,str) and v)
    if not isinstance(rid,str) or not re.fullmatch(r'[A-Fa-f0-9]{16,64}',rid) or any(s in rid.casefold() for s in sensitive):
        rid=''
    if category=='permission' and not rid:
        action='在开放平台的应用详情核对应用状态及千川授权权限，再查看该应用的授权记录。'
    detail=dict(stage=stage,category=category,platform_code=code,http_status=status,request_id=rid,message=message,action=action)
    pieces=[message]
    if code is not None:
        pieces.append('平台错误码 '+str(code)+'。')
    if status!=200:
        pieces.append('HTTP '+str(status)+'。')
    pieces.append(action)
    error=GrantExpired if category=='refresh_expired' else OAuthError
    return error(''.join(pieces),detail=detail)


def _id(value, label):
    value = str(value).strip()
    if not re.fullmatch(r'[1-9][0-9]{0,18}', value) or int(value) > 2**63 - 1:
        raise OAuthError('请填写完整的数字' + label + '。')
    return value


def _fields(query):
    pairs = parse_qsl(query, keep_blank_values=True, strict_parsing=True, max_num_fields=32)
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError('duplicate')
    return result


def _authorize_url(raw, app_id, nonce):
    try:
        if raw is not None and not isinstance(raw, str):
            raise ValueError
        raw = (raw or '').strip() or _DEFAULT_AUTH_URL
        if len(raw) > 8192 or any(ord(c) < 32 or ord(c) == 127 for c in raw):
            raise ValueError
        u = urlsplit(raw)
        host = (u.hostname or '').lower()
        if raw == REDIRECT_URI:
            raise OAuthError('这里填的是本机回调地址。请将它登记在巨量开放平台的应用回调设置中，工具箱里的授权链接可以留空。')
        if u.scheme != 'https' or u.netloc.lower() not in (host, host + ':443') or u.fragment:
            raise ValueError
        if (host, u.path) not in _AUTH_PAGES:
            if host == _QC_HOST and not u.path.startswith('/openapi/'):
                raise OAuthError('这里填的是千川投放后台地址。请清空可选的授权链接，保留 App ID 和 App Secret 后重新发起授权。')
            raise ValueError
        fields = _fields(u.query)
    except OAuthError:
        raise
    except (TypeError, ValueError):
        raise OAuthError('无法识别这个授权链接。可以留空，也可以从巨量开放平台的应用详情复制完整的官方授权 URL。') from None
    if fields.get('app_id', app_id) != app_id:
        raise OAuthError('官方授权链接中的 App ID 与填写的 App ID 不同。')
    if fields.get('redirect_uri', REDIRECT_URI) != REDIRECT_URI:
        raise OAuthError('官方授权链接中的 redirect_uri 与本机回调地址不同，请在应用详情核对。')
    # A console URL may constrain the account role. Only forward an explicit value.
    options = {k: fields[k] for k in ('scope', 'material_auth', 'account_role') if k in fields}
    options.update(app_id=app_id, redirect_uri=REDIRECT_URI, state=nonce)
    return urlunsplit(('https', host, u.path, urlencode(options), ''))


def _new_token_connection():
    try:
        return http.client.HTTPSConnection('api.oceanengine.com', timeout=15)
    except FileNotFoundError:
        raise OAuthError('工具箱缺少建立安全连接所需的证书文件。请修复工具箱安装包后再发起授权。') from None
    except OSError:
        raise OAuthError('工具箱无法加载本机的 HTTPS 证书配置。请检查本机证书配置后再发起授权。') from None


def check_authorization_transport():
    """Construct the same TLS context used by the exchange, without sending a request."""
    _new_token_connection().close()


def exchange_token(app_id, secret, auth_code):
    """Exchange once, without redirects, using the official v2 OAuth JSON contract."""
    return _token_request(_ACCESS_PATH, app_id, secret, {'auth_code': auth_code})


def refresh_access_token(app_id, secret, refresh_token):
    return _token_request('/open_api/oauth2/refresh_token/', app_id, secret, {'refresh_token': refresh_token})


def _token_request(path, app_id, secret, fields):
    body = json.dumps({'app_id': int(app_id), 'secret': secret, **fields}).encode('utf-8')
    conn = _new_token_connection()
    stage = 'refresh' if 'refresh_token' in fields else 'exchange'
    retry_hint = ('工具箱会自动重试，请检查网络。' if stage == 'refresh'
                  else '请重新发起授权。')
    try:
        conn.request('POST', path, body=body,
                     headers={'Content-Type': 'application/json', 'Accept': 'application/json'})
        response = conn.getresponse()
        status=int(response.status)
        content = response.read(_MAX_BODY + 1)
        if len(content) > _MAX_BODY:
            raise OAuthError('巨量开放平台的令牌响应超过读取上限。' + retry_hint)
        try:
            payload = json.loads(content)
        except (TypeError,ValueError):
            if status==200:
                raise
            payload={}
        if status!=200:
            raise _token_failure(stage,payload if isinstance(payload,dict) else {},status,[secret,*fields.values()])
        if not isinstance(payload, dict) or type(payload.get('code')) is not int:
            raise ValueError
        if payload['code'] != 0:
            raise _token_failure(stage,payload,status,[secret,*fields.values()])
        if not isinstance(payload.get('data'), dict):
            raise ValueError
        return {k: payload['data'][k] for k in ('access_token', 'advertiser_ids', 'expires_in',
                                                'refresh_token', 'refresh_token_expires_in')
                if k in payload['data']}
    except OAuthError:
        raise
    except ssl.SSLCertVerificationError:
        raise OAuthError('无法验证巨量开放平台的 HTTPS 证书，请核对本机时间和证书配置。' + retry_hint) from None
    except (OSError, http.client.HTTPException):
        hint = retry_hint if stage == 'refresh' else '请检查网络后重新发起授权。'
        raise OAuthError('无法取得巨量开放平台的令牌响应。' + hint) from None
    except (TypeError, ValueError):
        raise OAuthError('无法识别巨量开放平台的令牌响应。' + retry_hint) from None
    finally:
        conn.close()


def _duration(value):
    if isinstance(value, str) and re.fullmatch(r'[0-9]{1,19}', value.strip()):
        value = int(value.strip())
    if value is not None and (type(value) not in (int, float) or not 0 < value <= 2**63-1 or not math.isfinite(value)):
        raise OAuthError('已收到回调，但平台返回的授权有效期无效。请重新发起官方授权。')
    return value


def _grant(data, app, secret, previous=None):
    token = data.get('access_token') if isinstance(data, dict) else None
    if not isinstance(token, str) or not token.strip():
        raise OAuthError('已收到回调，但平台未返回访问凭证。请在工具箱重新发起官方授权。')
    prior = previous or {}
    now = time.time()
    lifetime = _duration(data.get('expires_in'))
    refresh = data.get('refresh_token') or prior.get('refresh_token', '')
    if not isinstance(refresh, str):
        raise OAuthError('平台返回的续期凭证格式无效。')
    refresh_lifetime = _duration(data.get('refresh_token_expires_in')) if refresh else None
    expires = now+lifetime if lifetime else 0
    values = data.get('advertiser_ids')
    ids = (list(dict.fromkeys(str(v) for v in values if re.fullmatch(r'[1-9][0-9]{0,18}', str(v))))
           if isinstance(values, list) else prior.get('seeds', []))
    return dict(mode='oauth', grant_id=prior.get('grant_id') or secrets.token_hex(16),
                app_id=app, secret=secret if refresh else '', token=token, seeds=ids,
                advertiser_id=prior.get('advertiser_id', ''), needs_selection=prior.get('needs_selection', False),
                expires=expires, refresh_token=refresh,
                renew_at=expires-min(300, lifetime/10) if lifetime and refresh else 0,
                refresh_expires=now+refresh_lifetime if refresh_lifetime else
                prior.get('refresh_expires', 0) if refresh == prior.get('refresh_token') else 0)


class _Handler(BaseHTTPRequestHandler):
    server_version = 'LocalCallback'
    sys_version = ''

    def setup(self):
        self.request.settimeout(3)
        super().setup()

    def log_message(self, *args):
        pass

    def send_error(self, code, message=None, explain=None):
        self._reply(code, '本机回调未接收此请求。')

    def _reply(self, status, text):
        content = ('<!doctype html><html lang="zh-CN"><meta charset="utf-8">'
                   '<title>千川授权</title><p>' + text + '</p></html>').encode()
        self.send_response(status)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Referrer-Policy', 'no-referrer')
        self.send_header('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'")
        self.send_header('X-Content-Type-Options', 'nosniff')
        self.send_header('Connection', 'close')
        self.send_header('Content-Length', str(len(content)))
        self.end_headers()
        if self.command != 'HEAD':
            self.wfile.write(content)

    def do_GET(self):
        if self.headers.get_all('Host') != [_HOST] or len(self.path) > 8192:
            return self._reply(400, '本机回调地址不符。')
        try:
            # BaseHTTPRequestHandler normalizes a leading double slash; validate the original target too.
            if self.requestline.split()[1].partition('?')[0] != _PATH:
                return self._reply(404, '本机回调路径不符。')
            u = urlsplit(self.path)
            if u.scheme or u.netloc or u.path != _PATH or u.fragment or not self.path.startswith(_PATH):
                return self._reply(404, '本机回调路径不符。')
            params = _fields(u.query)
        except ValueError:
            return self._reply(400, '回调参数无效，请返回工具箱查看进度。')
        rc, text = self.server.accept_callback(params)
        self._reply(rc, text)

    def do_POST(self):
        self._reply(405, '请通过浏览器完成官方授权。')


class _Listener(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = not hasattr(socket, 'SO_EXCLUSIVEADDRUSE')

    def __init__(self, accept_callback):
        self.accept_callback = accept_callback
        self.stopped = threading.Event()
        super().__init__(_ADDRESS, _Handler)
        self.timeout = 0.05
        self.thread = threading.Thread(target=self._serve, name='qianchuan-oauth-listener', daemon=True)

    def server_bind(self):
        if hasattr(socket, 'SO_EXCLUSIVEADDRUSE'):
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        super().server_bind()

    def _serve(self):
        try:
            while not self.stopped.is_set():
                self.handle_request()
        finally:
            self.server_close()

    def stop(self):
        self.stopped.set()
        self.thread.join()

    def handle_error(self, request, client_address):
        pass


class LocalOAuth:
    def __init__(self, service, *, opener=None, exchange=exchange_token, discovery=discover, timeout=600,
                 store=None, renew=refresh_access_token):
        self._service = service
        self._opener = opener or webbrowser.open
        self._exchange = exchange
        self._discover = discovery
        self._store, self._renew = store, renew
        self._record = None
        self._revision = 0
        self._loaded = self._saved = self._restoring_account = self._force_renew = False
        self._save_warning = ''
        self._last_rotation = 0
        self._last_error = None
        self._replacing = self._prior_invalid = False
        self._renewal_hold = ''
        self._timeout = min(float(timeout), 600)
        if self._timeout <= 0:
            raise ValueError('等待时间须为正数。')
        self._lock = threading.RLock()
        self._serial = 0
        self._discovery_id = 0
        self._timer = self._listener = None
        self._app = self._secret = self._nonce = self._token = ''
        self._advertiser = self._requested = ''
        self._accounts = {}
        self._workspaces = []
        self._blocked = set()
        self._complete_accounts = False
        self._accounts_message = ''
        self._refreshing = False
        self._seed_ids = []
        self._until = self._expires_at = 0
        self._phase, self._message = 'idle', '可以在本机发起千川授权。'

    def _state(self):
        return {'phase': self._phase, 'message': self._message, 'redirect_uri': REDIRECT_URI,
                'last_error':dict(self._last_error) if self._last_error else None,
                'advertisers': [{**row, 'workspace_ids': list(row.get('workspace_ids', []))}
                                for row in self._accounts.values()],
                'advertiser_id': self._advertiser, 'expires_at': self._expires_at,
                'workspaces': [dict(row) for row in self._workspaces],
                'accounts_complete': self._complete_accounts, 'accounts_message': self._accounts_message,
                'saved': self._saved, 'save_warning': self._save_warning,
                'persistent': self._store is not None,
                'refreshing': self._refreshing, 'can_refresh': self._phase in ('connected','choose_account') and bool(self._token) and not self._refreshing and
                (self._record or {}).get('mode') != 'manual',
                'can_switch': self._phase in ('connected', 'choose_account') and not self._refreshing and
                (self._record or {}).get('mode') != 'manual',
                'token_expires_at': int((self._record or {}).get('expires',0)) if self._token else 0}

    def _clear(self, phase, message, *, release_service=True):
        self._serial += 1
        self._phase, self._message = phase, message
        if self._timer:
            self._timer.cancel()
            self._timer = None
        if self._listener:
            self._listener.stop()
            self._listener = None
        if release_service and self._advertiser and self._token:
            self._service.disconnect_if_token(self._token)
        self._app = self._secret = self._nonce = self._token = ''
        self._until = self._expires_at = 0
        self._accounts, self._blocked, self._workspaces = {}, set(), []
        self._seed_ids = []
        self._complete_accounts = self._refreshing = False
        self._advertiser = self._requested = self._accounts_message = ''
        self._record = None
        self._restoring_account = self._force_renew = False
        self._last_rotation = 0
        self._replacing = self._prior_invalid = False
        self._renewal_hold = ''
        self._last_error = None

    def _end_attempt(self,phase,message,detail=None):
        """A replacement attempt owns its callback and timer, never the previous grant."""
        if not self._replacing:
            self._clear(phase,message)
        else:
            self._serial+=1
            if self._timer:
                self._timer.cancel()
                self._timer=None
            if self._listener:
                self._listener.stop()
                self._listener=None
            self._app=self._secret=self._nonce=self._requested=''
            self._until=self._expires_at=0
            self._replacing=False
            invalid,self._prior_invalid=self._prior_invalid,False
            expires=self._record.get('expires',0)
            self._phase='connected' if self._advertiser else 'choose_account'
            if invalid or (expires and expires<=time.time()):
                self._begin_restore(force_renew=invalid)
            else:
                self._message=message+' 已保留上次的授权连接。'
                self._arm_grant()
        self._last_error=detail

    def _remember(self, record):
        if self._store:
            try:
                self._revision, _ = self._store.update(self._revision, record)
                self._saved = record is not None
                self._save_warning = ''
            except GrantConflict:
                self._save_warning = '另一窗口已更新本机授权。下次打开将使用该窗口保存的连接。'
            except (OSError, ValueError, sqlite3.Error):
                self._save_warning = 'Windows 未能保存这次连接。请检查当前用户的数据目录后重试。'
        self._record = record

    def _load_once(self):
        if self._loaded or not self._store:
            return
        self._loaded = True
        try:
            self._revision, self._record = self._store.load()
            self._saved = self._record is not None
        except (OSError, ValueError, sqlite3.Error) as exc:
            if isinstance(exc, UnreadableGrant):
                self._revision, self._saved = exc.revision, True
            self._retry_later('暂时无法读取本机加密授权。请使用原 Windows 用户，或检查数据目录后重试。')
            return
        if self._record:
            self._begin_restore()

    def _retry_later(self, message):
        self._phase, self._message = 'restore_retry', message
        if self._timer:
            self._timer.cancel()
        self._until = 0
        self._timer = threading.Timer(60, self._retry_if_current, args=(self._serial,))
        self._timer.daemon = True
        self._timer.start()

    def _retry_if_current(self, serial):
        with self._lock:
            if serial == self._serial and self._phase == 'restore_retry':
                self._begin_restore()

    def _begin_restore(self, *, force_renew=False):
        if self._phase == 'restoring':
            return
        if self._timer:
            self._timer.cancel()
            self._timer = None
        self._serial += 1
        self._until = 0
        self._refreshing = False
        self._phase, self._message = 'restoring', '正在后台连接上次使用的千川投放户。'
        self._force_renew |= force_renew
        args = (self._serial, self._revision, self._record, self._force_renew)
        threading.Thread(target=self._restore, args=args, name='Restore saved Qianchuan grant', daemon=True).start()

    def _restore(self, serial, revision, record, forced):
        rotated = False
        renewal_error=None
        try:
            if self._store:
                current, saved = self._store.load()
                if current != revision or record is None:
                    # A newer record can also be a deliberate removal in a second window.
                    forced = forced and bool(saved and record and saved['token'] == record['token'])
                    revision, record = current, saved
            if record:
                now = time.time()
                expired = bool(record.get('expires') and record['expires'] <= now)
                due = bool(record.get('renew_at') and record['renew_at'] <= now)
                can_renew = bool(record.get('refresh_token') and
                                 (not record.get('refresh_expires') or record['refresh_expires'] > now))
                if (forced or expired) and not can_renew:
                    raise GrantExpired('已保存的访问凭证到期，平台需要重新授权。')
                if can_renew and (forced or expired or due):
                    def rotate(old):
                        try:
                            data = self._renew(old['app_id'], old['secret'], old['refresh_token'])
                        except GrantExpired:
                            if not forced and not expired:
                                # The provider can expire refresh rights before the current access token.
                                return {**old, 'refresh_token':'', 'secret':'', 'refresh_expires':0, 'renew_at':0}
                            raise
                        return _grant(data, old['app_id'], old['secret'], old)
                    try:
                        if self._store:
                            revision, record = self._store.update(revision, rotate)
                        else:
                            record = rotate(record)
                        rotated = True
                    except OAuthError as error:
                        if not error.detail or isinstance(error,GrantExpired) or error.detail['category'] in ('rate_limit','service'):
                            raise
                        if forced or expired:
                            raise
                        # An early renewal can be refused while the current access token
                        # remains valid. Do not repeat the same refresh until access expires.
                        renewal_error=error
        except GrantConflict:
            with self._lock:
                if serial == self._serial:
                    self._phase = 'restore_retry'
                    self._begin_restore()
            return
        except GrantExpired as error:
            with self._lock:
                if serial == self._serial:
                    self._revision = revision
                    self._expire_grant()
                    self._last_error=error.detail
            return
        except OAuthError as error:
            with self._lock:
                if serial!=self._serial:
                    return
                if error.detail and error.detail['category'] not in ('rate_limit','service'):
                    self._revision=revision
                    self._clear('error',str(error))
                    self._record=record
                    self._saved=bool(self._store and record)
                    self._force_renew=forced
                else:
                    self._retry_later(str(error))
                self._last_error=error.detail
            return
        except Exception:
            with self._lock:
                if serial == self._serial:
                    self._retry_later('暂时无法连接巨量开放平台或读取本机授权。工具箱会自动重试，也可以点「立即重试」。')
            return
        with self._lock:
            if serial != self._serial:
                return
            self._revision = revision
            self._saved = bool(record and self._store)
            self._force_renew = False
            if not record:
                self._clear('idle', '可以在本机发起千川授权。')
                return
            previous, prior_account = self._token, self._advertiser
            same_grant = self._record and self._record.get('grant_id') == record.get('grant_id')
            self._record, self._token = record, record['token']
            self._renewal_hold=record.get('grant_id','') if renewal_error else ''
            if renewal_error or rotated:
                self._last_error=renewal_error.detail if renewal_error else None
            if rotated:
                self._last_rotation = time.monotonic()
            self._seed_ids = list(record.get('seeds', []))
            requested = record.get('advertiser_id', '')
            self._arm_grant()
            if (same_grant and previous and prior_account == requested and requested and
                    self._service.replace_connection_token(previous, self._token)):
                self._phase, self._message = 'connected', str(renewal_error) if renewal_error else '已恢复当前投放户的连接。'
                return
            if previous and prior_account:
                self._service.disconnect_if_token(previous)
            self._advertiser = ''
            if record['mode'] == 'manual':
                try:
                    self._service.dispatch('connect', {'advertiser_id': requested, 'token': self._token,
                                                       **record.get('options', {})})
                except Exception as exc:
                    if token_invalid_code(getattr(exc, 'business_code', None)):
                        self._expire_grant()
                    else:
                        self._retry_later('暂时无法核验已保存的投放户。工具箱会自动重试。')
                    return
                self._advertiser, self._phase, self._message = requested, 'connected', '已恢复上次使用的千川投放户。'
                return
            self._requested, self._restoring_account = requested, bool(requested)
            self._accounts, self._workspaces, self._blocked = {}, [], set()
            self._refreshing = True
            self._discovery_id += 1
            discovery = self._discovery_id
        self._read_accounts(serial, discovery, record['token'], self._seed_ids, initial=True)

    def _arm_grant(self):
        if self._timer:
            self._timer.cancel()
            self._timer = None
        self._expires_at = self._until = 0
        expires = self._record.get('expires', 0)
        if expires:
            self._watch(max(.05, expires-time.time()))

    def _expire_grant(self):
        self._remember(None)
        self._clear('expired', '平台授权已失效，请重新授权后继续。')

    def _invalid_access(self):
        if self._record and self._record.get('refresh_token'):
            if self._last_rotation and time.monotonic()-self._last_rotation < 30:
                self._refreshing = False
                self._force_renew = True
                self._retry_later('平台暂未接受刚续期的访问凭证。工具箱会稍后自动重试。')
                return
            # A discovery using a newly restored token may itself report rejection.
            self._phase = 'restore_retry'
            self._begin_restore(force_renew=True)
        else:
            self._expire_grant()

    def _watch(self, seconds):
        if self._timer:
            self._timer.cancel()
        self._until = time.monotonic() + seconds
        self._expires_at = int(time.time() + seconds)
        self._schedule_expiry(seconds)

    def _schedule_expiry(self, seconds):
        # The Windows native wait has a shorter maximum than an OAuth lifetime.
        if self._can_rotate():
            seconds = min(seconds, max(.05, self._record['renew_at']-time.time()))
        self._timer = threading.Timer(min(seconds, 86400), self._expire, args=(self._serial, self._until))
        self._timer.daemon = True
        self._timer.start()

    def _expire(self, serial, deadline):
        with self._lock:
            if self._serial == serial and self._until == deadline:
                remaining = deadline - time.monotonic()
                if self._can_rotate() and self._record['renew_at'] <= time.time():
                    self._begin_restore()
                elif remaining > 0:
                    self._schedule_expiry(remaining)
                else:
                    self._deadline()

    def _can_rotate(self):
        r = self._record or {}
        return (not self._replacing and r.get('grant_id')!=self._renewal_hold and r.get('renew_at') and
                (not r.get('refresh_expires') or r['refresh_expires'] > time.time()))

    def _deadline(self):
        if self._replacing or (not self._token and self._phase in ('waiting','exchanging')):
            self._end_attempt('expired','本次授权已超时，请重新发起。')
        elif self._record:
            self._invalid_access()
        else:
            self._clear('expired', '本次授权已超时，请重新发起。')

    def _check_time(self):
        if self._until and time.monotonic() >= self._until:
            self._deadline()

    def dispatch(self, action, payload=None):
        data = payload or {}
        if action == 'start':
            return self.start(data)
        if action == 'select':
            return self.select(data.get('advertiser_id'), data.get('expected_advertiser_id'))
        if action == 'refresh':
            return self.refresh()
        if action == 'stop_refresh':
            return self.stop_refresh()
        if action == 'status':
            return self.status()
        if action == 'resume':
            with self._lock:
                self._load_once()
                if self._phase == 'restore_retry' or (self._saved and self._phase in ('cancelled', 'idle', 'error', 'expired')):
                    self._begin_restore()
                return self._state()
        if action == 'forget':
            with self._lock:
                self._load_once()
                if self._store:
                    try:
                        self._revision, _ = self._store.update(self._revision, None)
                    except GrantConflict:
                        raise OAuthError('另一窗口已更新授权。请重新打开账户设置再移除。') from None
                    except (OSError, ValueError, sqlite3.Error):
                        raise OAuthError('暂未能移除本机授权。请检查数据目录后重试。') from None
                self._saved, self._save_warning = False, ''
                self._clear('idle', '已移除这台电脑保存的千川 API 授权。')
                return self._state()
        if action == 'cancel':
            return self.cancel()
        raise OAuthError('不支持的本机授权操作。')

    def status(self):
        with self._lock:
            self._load_once()
            self._check_time()
            return self._state()

    def start(self, data):
        aid = _id(data.get('app_id'), 'App ID')
        secret = data.get('app_secret')
        if not isinstance(secret, str) or not secret.strip() or len(secret) > 4096:
            raise OAuthError('请填写应用的 App Secret。')
        advertiser = _id(data['advertiser_id'], '广告账户 ID') if data.get('advertiser_id') else ''
        nonce = secrets.token_urlsafe(32)
        url = _authorize_url(data.get('authorization_url'), aid, nonce)
        with self._lock:
            self._load_once()
            self._check_time()
            if self._phase in ('waiting', 'exchanging'):
                raise OAuthError('本次授权正在进行，若要重新开始请先取消。')
            check_authorization_transport()
            if self._record and self._token and self._phase in ('connected','choose_account'):
                self._serial+=1
                self._discovery_id+=1
                self._replacing=True
                self._refreshing=False
                self._last_error=None
                if self._timer:
                    self._timer.cancel()
                    self._timer=None
            else:
                self._clear('idle', '')
            serial = self._serial
            try:
                self._listener = _Listener(lambda fields: self._accept(serial, fields))
            except OSError:
                self._end_attempt('error', '本机回调端口 17645 无法监听，请检查端口占用后重试。')
                return self._state()
            self._listener.thread.start()
            self._app, self._secret, self._nonce = aid, secret, nonce
            self._requested = advertiser
            self._phase, self._message = 'waiting', '请在系统浏览器完成巨量官方授权，然后返回工具箱。'
            self._watch(self._timeout)
        try:
            opened = self._opener(url)
        except Exception:
            opened = False
        with self._lock:
            if not opened and self._serial == serial and self._phase == 'waiting':
                self._end_attempt('error', '无法打开系统浏览器，请设置默认浏览器后再次发起授权。')
            return self._state()

    def _accept(self, serial, fields):
        with self._lock:
            self._check_time()
            nonce = fields.get('state', '')
            if (serial != self._serial or self._phase != 'waiting' or not nonce.isascii()
                    or not secrets.compare_digest(self._nonce, nonce)):
                return 400, '本次请求未通过校验，请返回工具箱。'
            code = fields.get('auth_code', '')
            if 'error' in fields and 'auth_code' not in fields:
                denied=fields.get('error')=='access_denied'
                message='官方授权页返回未同意授权。' if denied else '官方授权页未返回授权码。'
                detail=dict(stage='callback',category='access_denied' if denied else 'callback_error',platform_code=None,
                            http_status=None,request_id='',message=message,action='从工具箱重新打开官方授权页，核对并确认此应用。')
                self._end_attempt('cancelled',message,detail)
                return 200, '本次授权未完成，可以返回工具箱。'
            if 'error' in fields or not code or len(code) > 4096 or any(ord(c) < 33 or ord(c) == 127 for c in code):
                return 400, '回调参数无效，请返回工具箱。'
            self._phase, self._message = 'exchanging', '已收到本次授权，正在向巨量开放平台核验。'
            if self._listener:
                self._listener.stop()
                self._listener = None
            args = (serial, self._app, self._secret, code)
            self._nonce = self._secret = self._app = ''
            threading.Thread(target=self._complete, args=args, name='qianchuan-oauth-exchange', daemon=True).start()
            return 200, '工具箱已收到官方回调。请返回 AIXKOM 电商工具箱查看连接结果并选择投放户。'

    def _complete(self, serial, app, secret, code):
        try:
            data = self._exchange(app, secret, code)
            record = _grant(data, app, secret)
            token, ids = record['token'], record['seeds']
        except Exception as error:
            with self._lock:
                if serial == self._serial:
                    reason = str(error) if isinstance(error,OAuthError) else '已收到回调，但读取官方授权结果时出错，请重新发起授权。'
                    self._end_attempt('error',reason,error.detail if isinstance(error,OAuthError) else None)
            return
        with self._lock:
            self._check_time()
            if serial != self._serial or self._phase != 'exchanging':
                return
            if self._replacing:
                if self._advertiser and self._token:
                    self._service.disconnect_if_token(self._token)
                self._replacing=self._prior_invalid=False
                self._advertiser=''
                self._accounts,self._workspaces,self._blocked={},[],set()
                self._accounts_message=''
                self._complete_accounts=False
            self._token, self._seed_ids = token, ids
            record['advertiser_id'] = self._requested
            self._remember(record)
            self._arm_grant()
            self._refreshing = True
            self._discovery_id += 1
            discovery_id = self._discovery_id
            self._message = '授权回调已通过，正在读取授权工作台及下属千川投放账户。'
        self._read_accounts(serial, discovery_id, token, ids, initial=True)

    def _read_accounts(self, serial, discovery_id, token, ids, *, initial):
        def active():
            with self._lock:
                self._check_time()
                return serial == self._serial and discovery_id == self._discovery_id and bool(self._token)

        try:
            if not active():
                return
            result = self._discover(token, ids, active=active)
            accounts = {row['id']: dict(row) for row in result['advertisers']}
            blocked = set(result['blocked_ids'])
            workspaces = list(result.get('workspaces', []))
            complete = result['complete'] is True
            message = result.get('message') or ''
        except TokenInvalid:
            with self._lock:
                if active():
                    self._invalid_access()
                return
        except Exception:
            accounts, blocked, workspaces, complete = {}, set(), [], False
            message = '未能读取官方授权账户清单，请刷新或填写投放账户 ID 核验。'
        with self._lock:
            if not active():
                return
            self._refreshing = False
            if not complete:
                # A partial scan cannot turn a known management account into a manual candidate.
                blocked.update(self._blocked)
                if self._advertiser and self._advertiser not in blocked and self._advertiser not in accounts:
                    old = self._accounts.get(self._advertiser)
                    if old:
                        accounts[self._advertiser] = dict(old)
            self._blocked, self._workspaces = blocked, workspaces
            self._accounts = {aid: row for aid, row in accounts.items() if aid not in blocked}
            self._complete_accounts, self._accounts_message = complete, message
            if self._advertiser and (self._advertiser in blocked or
                                     (complete and self._advertiser not in self._accounts)):
                self._service.disconnect_if_token(token)
                self._advertiser = ''
                self._remember({**self._record, 'advertiser_id': '', 'needs_selection': True})
            self._phase = 'connected' if self._advertiser else 'choose_account'
            if not initial:
                self._message = ('已刷新本次授权的千川投放户。' if complete else
                                 '官方账户列表未读全，可刷新或输入投放账户 ID 核验。')
                return
            requested = self._requested
            self._requested = ''
            if requested:
                if requested in blocked or (complete and requested not in self._accounts):
                    self._restoring_account = False
                    self._remember({**self._record, 'advertiser_id': '', 'needs_selection': True})
                    self._message = '上次指定的投放户不在当前授权清单中，请选择工作台下的投放账户。'
                else:
                    self._connect(requested)
            elif len(self._accounts) == 1 and complete and not self._record.get('needs_selection'):
                self._connect(next(iter(self._accounts)))
            else:
                self._message = ('请选择本次授权的千川投放账户。' if self._accounts else
                                 '已读完授权清单，未发现千川投放账户。' if complete else
                                 '授权清单未读全，请刷新或填写广告账户 ID 以核验访问权限。')

    def refresh(self):
        with self._lock:
            self._check_time()
            if self._refreshing:
                return self._state()
            if self._phase not in ('choose_account', 'connected') or not self._token:
                raise OAuthError('请先完成本次浏览器授权，再刷新投放账户。')
            self._refreshing = True
            self._discovery_id += 1
            self._message = '正在刷新已授权工作台及其投放账户。'
            args = (self._serial, self._discovery_id, self._token, list(self._seed_ids))
            threading.Thread(target=self._read_accounts, args=args, kwargs={'initial': False},
                             name='qianchuan-oauth-accounts', daemon=True).start()
            return self._state()

    def stop_refresh(self):
        with self._lock:
            self._check_time()
            if self._refreshing:
                self._discovery_id += 1
                self._refreshing = False
                self._complete_accounts = False
                self._requested = ''
                self._phase = 'connected' if self._advertiser else 'choose_account'
                self._accounts_message = '已停止本轮读取，尚未核对全部投放账户。'
                self._message = ('已保留当前投放账户。' if self._advertiser else
                                 '已保留本次授权，可刷新列表或填写投放账户 ID 核验。')
            return self._state()

    def _connect(self, advertiser):
        # Connect validates and commits under the service lock. Do not discard the active account on a failed switch.
        row = self._accounts.get(advertiser)
        data = {'token': self._token, 'advertiser_id': advertiser}
        if row is None or row.get('source') in ('direct', 'verified'):
            data['verify_account_access'] = True
        try:
            self._service.dispatch('connect', data)
        except Exception as error:
            if token_invalid_code(getattr(error, 'business_code', None)):
                self._invalid_access()
                return
            if self._restoring_account:
                self._retry_later('上次投放户暂未连接成功。工具箱会自动重试，请检查网络和该账户的权限。')
                return
            category=getattr(error,'category',None)
            if category in API_RECOVERY and category!='platform':
                self._message = ''.join(API_RECOVERY[category])
            else:
                self._message = '未核验到所选账户的千川读取权限，请检查网络、授权范围与账户 ID。'
            if self._advertiser:
                self._message += '当前连接仍为 ' + self._advertiser + '。'
            return
        self._advertiser = advertiser
        if row is None:
            self._accounts[advertiser] = {'id': advertiser, 'name': '', 'workspace_ids': [], 'source': 'verified'}
        self._phase = 'connected'
        self._message = '已恢复上次使用的千川投放户。' if self._restoring_account else '千川投放账户已核验并连接。'
        self._restoring_account = False
        if self._record and self._record.get('advertiser_id') != advertiser:
            self._remember({**self._record, 'advertiser_id': advertiser, 'needs_selection': False})
        self._check_time()

    def select(self, value, expected=None):
        advertiser = _id(value, '广告账户 ID')
        with self._lock:
            self._check_time()
            if self._phase not in ('choose_account', 'connected') or not self._token:
                raise OAuthError('当前没有可用于切换账户的授权，请重新发起授权。')
            if self._refreshing:
                raise OAuthError('正在刷新工作台授权账户，请稍后选择。')
            if expected is not None and str(expected) != self._advertiser:
                raise OAuthError('当前投放账户已改变，请刷新后重新选择。')
            if advertiser in self._blocked:
                raise OAuthError('此 ID 为管理账户、其他业务账户或已失效授权，请选择其下的千川投放账户。')
            if self._complete_accounts and advertiser not in self._accounts:
                raise OAuthError('请选择本次官方返回的已授权千川投放账户。')
            self._connect(advertiser)
            return self._state()

    def connect_manual(self, data):
        with self._lock:
            self._load_once()
            result = self._service.dispatch('connect', data)
            self._clear('idle', '已改用手动令牌连接。', release_service=False)
            if self._store:
                self._token, self._advertiser = str(data['token']).strip(), result['advertiser_id']
                options = {'compare_ids': result['compare_ids']}
                if data.get('shop_credentials'):
                    options['shop_credentials'] = {k: data['shop_credentials'].get(k) for k in ('app_key','app_secret','token')}
                self._remember(dict(mode='manual', grant_id=secrets.token_hex(16), token=self._token,
                                    advertiser_id=self._advertiser, options=options))
                self._phase, self._message = 'connected', '千川投放账户已核验并连接。'
            return result

    def dispatch_service(self, action, data):
        if action == 'connect':
            return self.connect_manual(data)
        with self._lock:
            self._load_once()
            self._check_time()
            if self._phase in ('restoring','restore_retry') and action not in ('status','save_palette','manual_roi_record','manual_roi_status'):
                raise OAuthError(self._message)
            serial = self._serial if self._token and self._advertiser else None
        # Do not hold the OAuth lock during a business operation. The service has
        # released its lock before an error can be handled here.
        try:
            return self._service.dispatch(action, data)
        except Exception as error:
            if serial is not None and token_invalid_code(getattr(error, 'business_code', None)):
                with self._lock:
                    if self._serial == serial:
                        if self._replacing:
                            self._prior_invalid=True
                            raise OAuthError('上次连接的访问凭证已失效，新的官方授权仍在进行。') from None
                        self._invalid_access()
                        raise OAuthError(self._message) from None
            raise

    def cancel(self):
        with self._lock:
            if self._replacing:
                self._end_attempt('cancelled','已取消这次更换授权。')
            elif self._phase in ('waiting', 'exchanging', 'choose_account', 'connected'):
                if self._record:
                    self._remember(None)
                self._clear('cancelled', '本次授权已取消。')
            return self._state()

    def close(self):
        with self._lock:
            self._loaded = True
            self._clear('idle', '授权会话已关闭。')
