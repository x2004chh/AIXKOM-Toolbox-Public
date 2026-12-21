"""Resolve Douyin's public account identifiers without account cookies."""
from __future__ import annotations

import json
import re
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime


API = "https://www.iesdouyin.com/web/api/v2/user/info/"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
HOSTS = {"douyin.com", "www.douyin.com", "v.douyin.com", "m.douyin.com", "iesdouyin.com", "www.iesdouyin.com"}
MAX_RESPONSE = 2 * 1024 * 1024


class LookupError(Exception):
    def __init__(self, message: str, code: str = "lookup_failed"):
        super().__init__(message)
        self.code = code


def allowed_url(url: str) -> str:
    try:
        parsed = urllib.parse.urlsplit(url)
        valid = parsed.scheme == "https" and parsed.hostname in HOSTS and not parsed.username and not parsed.password and parsed.port in (None, 443)
    except ValueError:
        valid = False
    if not valid:
        raise LookupError("请使用抖音官方的 HTTPS 主页或分享链接。", "invalid_url")
    return url


class SafeRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        allowed_url(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch(url: str) -> tuple[str, str]:
    allowed_url(url)
    request = urllib.request.Request(url, headers={"User-Agent": UA, "Accept": "application/json,text/html;q=0.9", "Referer": "https://www.iesdouyin.com/"})
    try:
        with urllib.request.build_opener(SafeRedirect()).open(request, timeout=15) as response:
            final_url = allowed_url(response.geturl())
            content = response.read(MAX_RESPONSE + 1)
            if len(content) > MAX_RESPONSE:
                raise LookupError("平台返回内容过大，请使用该账号的主页分享链接。", "large_response")
            return content.decode("utf-8", errors="replace"), final_url
    except urllib.error.HTTPError as exc:
        if exc.code in (403, 429):
            raise LookupError("抖音暂时限制了查询，请稍后再试。", "platform_limited") from exc
        raise LookupError(f"抖音返回 HTTP {exc.code}，请确认链接有效后重试。", "http_error") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise LookupError("连接抖音失败，请检查网络后重试。", "network_error") from exc


def parse_input(value: str) -> tuple[str, str]:
    value = value.strip()
    if not value or len(value) > 4096:
        raise LookupError("请输入抖音号或主页分享链接。", "invalid_input")
    match = re.search(r"https?://[^\s<>\"'，。；]+", value)
    if match:
        url = match.group(0).rstrip(")）]】,;!")
        allowed_url(url)
        if urllib.parse.urlsplit(url).hostname == "v.douyin.com":
            _, url = fetch(url)
        path = urllib.parse.urlsplit(url).path
        profile = re.fullmatch(r"/(?:share/)?user/(MS4w[A-Za-z0-9_.-]{12,200})/?", path)
        if not profile:
            raise LookupError("这不是可识别的达人主页链接。请在达人主页点「分享」并复制链接。", "profile_required")
        return "sec_uid", profile.group(1)
    if re.fullmatch(r"MS4w[A-Za-z0-9_.-]{12,200}", value):
        return "sec_uid", value
    value = re.sub(r"^(?:抖音号\s*[:：]?\s*|@)", "", value).strip()
    if not re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", value):
        raise LookupError("请填写抖音号（不是昵称），或粘贴完整的主页分享链接。", "invalid_input")
    return "unique_id", value


def get_user(key: str, value: str) -> dict:
    text, _ = fetch(API + "?" + urllib.parse.urlencode({key: value}))
    try:
        data = json.loads(text)
    except (ValueError, TypeError) as exc:
        raise LookupError("抖音返回了验证页面，暂时无法查询。请稍后再试或更换主页分享链接。", "platform_limited") from exc
    if not isinstance(data, dict):
        raise LookupError("抖音返回格式发生变化，请稍后再试。", "response_changed")
    user = data.get("user_info")
    if data.get("status_code") != 0 or not isinstance(user, dict) or not user.get("sec_uid"):
        raise LookupError("未找到这个抖音号，或平台暂不支持查询。请核对抖音号，也可使用主页分享链接。", "not_found")
    return user


def numeric_uid(user: dict) -> tuple[str, str]:
    """Only read the target user's ID; never use a share URL's sharer ID."""
    identities = set()
    sources = []
    direct = str(user.get("uid", ""))
    if re.fullmatch(r"[1-9][0-9]{0,24}", direct):
        identities.add(direct)
        sources.append("抖音公开账号信息的 UID 字段")
    target_sec = user.get("sec_uid")
    for card in user.get("card_entries") or []:
        if not isinstance(card, dict):
            continue
        parsed = urllib.parse.urlsplit(card.get("goto_url") or "")
        if parsed.scheme != "sslocal" or parsed.netloc != "goods" or parsed.path != "/shop":
            continue
        query = urllib.parse.parse_qs(parsed.query)
        # Require the shopping-window owner to be this exact profile.
        if query.get("sec_uid") != [target_sec]:
            continue
        ids = query.get("uid", [])
        if len(ids) == 1 and re.fullmatch(r"[1-9][0-9]{0,24}", ids[0]):
            identities.add(ids[0])
            sources.append("该账号公开橱窗链接的 UID 参数")
    if len(identities) > 1:
        raise LookupError("平台返回了不一致的账号标识，已停止输出 UID。请在精选联盟核对账号。", "identity_conflict")
    if not identities:
        return "", "平台公开信息未返回数字 UID"
    return identities.pop(), "、".join(dict.fromkeys(sources))


def lookup(value: str) -> dict:
    key, identifier = parse_input(value)
    user = get_user(key, identifier)
    sec_uid = str(user["sec_uid"])
    if key == "sec_uid" and sec_uid != identifier:
        raise LookupError("返回的账号与主页不一致，已停止输出 UID。", "identity_mismatch")
    douyin_id = str(user.get("unique_id") or "")
    short_id = str(user.get("short_id") or "")
    if short_id == "0":
        short_id = ""
    if key == "unique_id":
        if identifier.casefold() not in {douyin_id.casefold(), short_id.casefold()}:
            raise LookupError("返回的抖音号与输入不一致，已停止输出 UID。", "identity_mismatch")
        # Independent lookup by immutable public profile identifier.
        confirmed = get_user("sec_uid", sec_uid)
        if (str(confirmed.get("sec_uid")) != sec_uid
                or str(confirmed.get("unique_id") or "") != douyin_id
                or (identifier.casefold() != douyin_id.casefold()
                    and str(confirmed.get("short_id") or "").casefold() != identifier.casefold())):
            raise LookupError("两次查询的账号信息不一致，请稍后重试。", "identity_mismatch")
        user = confirmed
    uid, source = numeric_uid(user)
    avatars = (user.get("avatar_thumb") or {}).get("url_list") or []
    avatar = next((u for u in avatars if isinstance(u, str) and urllib.parse.urlsplit(u).scheme == "https" and (urllib.parse.urlsplit(u).hostname or "").endswith(".douyinpic.com")), "")
    return {
        "uid": uid, "nickname": str(user.get("nickname") or ""),
        "douyin_id": douyin_id or short_id,
        "sec_uid": sec_uid, "profile_url": "https://www.douyin.com/user/" + sec_uid,
        "avatar": avatar, "source": source, "queried_at": datetime.now().astimezone().isoformat(timespec="seconds"),
        "status": "success" if uid else "uid_unavailable",
        "message": "已取得数字 UID；在精选联盟识别后核对昵称与账号。" if uid else "已找到账号，但公开信息未返回数字 UID。可能未展示橱窗；请到精选联盟核验。",
    }
