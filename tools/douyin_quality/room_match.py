"""Match one Douyin target per resolve. Recommendations are never stream sources."""
from __future__ import annotations

import re
from urllib.parse import parse_qs, urlparse

from .douyin_data import as_object, canonical_live_url, profile_id


def _field(obj, *keys):
    return next((str(obj[k]) for k in keys if obj.get(k) not in (0, "0", "", None)), "")


def _web(url):
    return canonical_live_url(url).rsplit("/", 1)[-1]


def _broadcast(room):
    # Use a decimal string first: the numeric JS copy may have lost precision.
    return _field(room, "id_str", "idStr", "room_id_str", "roomIdStr", "id", "room_id", "roomId")


def _uid(user):
    return _field(user, "uid", "id_str", "idStr", "id")


def _primary(payload):
    """Read only primary containers. Never walk arbitrary lists of rooms."""
    data = as_object(payload.get("data"))
    owner = as_object(data.get("user") or payload.get("user"))
    if "data" in data:
        # /web/enter: similar_rooms is a sibling of data, even when data is empty.
        primary = data["data"]
    elif isinstance(payload.get("data"), list):
        primary = payload["data"]
    elif "room" in data:
        primary = data["room"]
    elif "room" in payload:
        primary = payload["room"]
    elif any(k in data for k in ("stream_url", "streamUrl", "status")):
        primary = data
    elif any(k in payload for k in ("stream_url", "streamUrl", "status")):
        primary = payload
    else:
        # Only named main-room SSR slots. Other widgets can carry complete streams.
        store = as_object(payload.get("roomStore") or data.get("roomStore"))
        info = as_object(store.get("roomInfo") or payload.get("roomInfo") or data.get("roomInfo"))
        primary = info.get("room") or info.get("roomData")
    rows = primary if isinstance(primary, list) else [primary]
    if len(rows) > 100:
        return
    for raw in rows:
        room = as_object(raw)
        if not room or not any(k in room for k in ("stream_url", "streamUrl", "status")):
            continue
        broadcaster = as_object(room.get("owner"))
        # The top-level owner describes a single main room, not a collection.
        if not broadcaster and len(rows) == 1:
            broadcaster = owner
        yield room, broadcaster


class RoomTarget:
    def __init__(self, requested_url):
        self.web = _web(requested_url)
        self.profile = profile_id(requested_url)
        self.broadcast = ""
        self.author = ""
        self.share = urlparse(requested_url).hostname == "v.douyin.com"
        self.observe(requested_url)

    def observe(self, url, *, redirect=False):
        """Observe only top-level page/redirect URLs. Never replace an existing pin."""
        parsed = urlparse(url)
        if self.share and parsed.hostname in {"webcast.amemv.com", "webcast.douyin.com"}:
            reflow = re.fullmatch(r"/(?:douyin/)?webcast/reflow/([0-9]{6,24})/?", parsed.path)
            if reflow and not self.broadcast:
                self.broadcast = reflow[1]
        if self.share and not redirect and not self.web and not self.profile:
            self.web = _web(url)
            self.profile = profile_id(url)

    def bind_profile(self, page, user, room=None):
        """A verified profile can authorize one desktop page and one live session."""
        if not self.profile or _field(user, "sec_uid", "secUid") != self.profile:
            return False
        rid, uid, session = _web(page), _uid(user), _broadcast(room or {})
        if ((self.web and rid and self.web != rid) or
                (self.author and uid and self.author != uid) or
                (self.broadcast and room is not None and self.broadcast != session)):
            return False
        self.web = self.web or rid
        self.author = self.author or uid
        self.broadcast = self.broadcast or session
        return True

    def select(self, payload, current_url, response_url=""):
        self.observe(current_url)
        current, response = _web(current_url), urlparse(response_url)
        if current and current != self.web:
            return None
        if profile_id(current_url) and profile_id(current_url) != self.profile:
            return None
        if response_url and response.hostname not in {
                "live.douyin.com", "www.douyin.com", "douyin.com", "webcast.douyin.com",
                "webcast.amemv.com", "www.iesdouyin.com", "v.douyin.com"}:
            return None
        query = parse_qs(response.query)
        web_ids = query.get("web_rid", [])
        if web_ids and any(rid != self.web for rid in web_ids):
            return None
        if _web(response_url) and _web(response_url) != self.web:
            return None
        entry = (response.path.rstrip("/") == "/webcast/room/web/enter"
                 and bool(web_ids) and self.web and current == self.web)
        matches = []
        primary = list(_primary(payload))
        for room, owner in primary:
            rid = _field(room, "web_rid", "webRid")
            owner_rid = _field(owner, "web_rid", "webRid")
            session = _broadcast(room)
            sec = _field(owner, "sec_uid", "secUid")
            uid = _uid(owner)
            if self.web and any(value and value != self.web for value in (rid, owner_rid)):
                continue
            if self.profile and sec and sec != self.profile:
                continue
            if self.author and uid and uid != self.author:
                continue
            if self.broadcast and session != self.broadcast:
                continue
            exact = bool(self.broadcast or (self.web and self.web in (rid, owner_rid))
                         or (self.profile and sec == self.profile) or (self.author and uid == self.author))
            if not (exact or (entry and len(primary) == 1)):
                continue
            matches.append((exact, room, owner))
        # A request's web_rid identifies the response, not every room inside it.
        exact_rows = [(r, o) for exact, r, o in matches if exact]
        if len(exact_rows) == 1:
            return exact_rows[0]
        if len(matches) == 1:
            return matches[0][1:]
        return None
