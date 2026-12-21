"""On-demand, read-only Douyin account check. Return only a verdict to the host."""
from __future__ import annotations

import threading
import time
from contextlib import contextmanager

from . import browser_login, douyin_auth
from .cdp_session import apply_task_headers, cdp_call

SELF = "https://www.douyin.com/user/self"
_check = threading.Lock()

# Only collect flags from the official personal page. Never forward its text,
# account details, cookies or URLs to the host or to the chat.
SIGNALS = r"""(() => {
  if (location.origin !== 'https://www.douyin.com' || !document.body) return {};
  const visible = e => e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden';
  const text = document.body.innerText || '';
  const lines = new Set(text.split('\n').map(s=>s.trim()));
  const has = (...xs) => xs.some(x=>lines.has(x));
  const challenge = [...document.querySelectorAll(
    '#captcha_container,iframe[src*="/verifycenter/captcha/"],iframe[src*="/captcha/"]'
  )].some(visible) || /请完成(下方|下列|安全)验证|拖动滑块|环境存在安全风险|访问过于频繁/.test(text);
  const self = /^\/user\/self\/?$/.test(location.pathname);
  const area = document.querySelector('[data-e2e="user-info"]');
  const identity = /抖音号[：:]\s*[^\s-]/.test(area?.innerText || '');
  const personal = has('私密作品','编辑资料','编辑个人资料','编辑主页','编辑个人信息');
  const account = self && identity && personal && has('获赞') && has('粉丝');
  const login = has('扫码登录','验证码登录','密码登录','登录后查看','立即登录');
  const panel = (text.includes('扫码登录') && /验证码登录|密码登录/.test(text))
      || /登录后(查看个人主页|抖音更懂你|即可查看你的作品)/.test(text);
  const expired = [...lines].some(t=>/^登录(状态|信息)?(已)?(失效|过期)[，,。 ]*请重新登录[。！!]*$/.test(t));
  return {self, challenge, account, login, panel, expired,
          ready:document.readyState!=='loading'};
})()"""


def classify(flags):
    if flags.get("challenge"):
        return "verification"
    if not flags.get("self") or not flags.get("ready"):
        return "unknown"
    if flags.get("account") and (flags.get("expired") or flags.get("panel")):
        return "unknown"
    if flags.get("account"):
        return "valid"
    if flags.get("expired") or (flags.get("login") and flags.get("panel")):
        return "expired"
    return "unknown"


def _session_present(ws):
    result = cdp_call(ws, "Network.getCookies", {"urls": [SELF]}, request_id=41000, timeout=2)
    return any(c.get("name") in ("sessionid", "sessionid_ss") and len(str(c.get("value") or "")) >= 8
               for c in result.get("cookies") or [])


@contextmanager
def _account_page(saved):
    import websockets.sync.client as client
    # Use the same dedicated profile as recording, never a user's everyday browser.
    # If only the saved export exists, try it in a disposable browser context.
    with browser_login.recording_tab() as (pool, tab):
        with client.connect(tab.ws_url, open_timeout=3, close_timeout=1) as ws:
            if _session_present(ws):
                yield ws
                return
        headers = {"Cookie": saved["cookie"]}
        if saved.get("ua"):
            headers["User-Agent"] = saved["ua"]
        temp = pool.new_task_tab(headers)
        try:
            if not temp.browser_context_id:
                raise RuntimeError("missing isolated context")
            with client.connect(temp.ws_url, open_timeout=3, close_timeout=1) as ws:
                apply_task_headers(ws, SELF, headers)
                if not _session_present(ws):
                    raise RuntimeError("saved state unavailable")
                yield ws
        finally:
            pool.close_tab(temp.target_id)


def _online(saved):
    with _account_page(saved) as ws:
        cdp_call(ws, "Network.setCacheDisabled", {"cacheDisabled": True}, request_id=41001, timeout=2)
        result = cdp_call(ws, "Page.navigate", {"url": SELF}, request_id=41002, timeout=5)
        if result.get("errorText"):
            return "unknown"
        deadline = time.monotonic() + 9
        previous, since = None, 0
        while time.monotonic() < deadline:
            res = cdp_call(ws, "Runtime.evaluate",
                           {"expression": SIGNALS, "returnByValue": True}, request_id=41003, timeout=2)
            verdict = classify(res.get("result", {}).get("value") or {})
            if verdict == "verification":
                return verdict
            if verdict != previous:
                previous, since = verdict, time.monotonic()
            # The visitor login shell can briefly appear before hydration.
            if verdict != "unknown" and time.monotonic() - since >= (3 if verdict == "expired" else .5):
                return verdict
            time.sleep(.25)
    return "unknown"


def verify():
    if not _check.acquire(blocking=False):
        return {"status": "busy"}
    try:
        saved = douyin_auth.load()
        if not saved:
            return {"status": "unknown" if douyin_auth.cookie_path().exists() else "missing"}
        if not browser_login._has_login(saved.get("cookie", "")):
            return {"status": "unknown" if (saved.get("extra") or {}).get("source") == "user-login-window" else "missing"}
        verdict = _online(saved)
        if douyin_auth.load() != saved:
            return {"status": "unknown"}
        return {"status": verdict}
    except Exception:
        return {"status": "unknown"}
    finally:
        _check.release()
