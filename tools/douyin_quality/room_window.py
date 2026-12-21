"""Collect several verified responses for one room before probing its streams."""
from __future__ import annotations

from urllib.parse import urlparse

from . import highest
from .room_match import _broadcast, _field, _uid, _web


def _rank(info):
    return highest._RANK.get(highest._label(info.quality), 0)


class RoomWindow:
    """The first watch can fall back promptly. A running recorder can wait longer."""

    def __init__(self, target, requested):
        self.target = target
        self.automatic = requested == "OD"
        self.background = self.automatic and highest.is_rechecking()
        self.until = float("inf")
        self.main = self.preview = None
        self.entered = False

    def accepts(self, room, owner):
        """Called *after* RoomTarget matched the primary response.

        A later response can fill a missing identifier. A conflicting one must
        never be mixed into the stream set or invalidate an already live room.
        """
        sid, uid = _broadcast(room), _uid(owner)
        sec = _field(owner, "sec_uid", "secUid")
        web = _field(room, "web_rid", "webRid") or _field(owner, "web_rid", "webRid")
        for candidate in (self.main, self.preview):
            if candidate is None:
                continue
            for old, new in ((candidate.room_id, sid), (candidate.author_id, uid),
                             (candidate.aix_profile_id, sec), (candidate.aix_web_id, web)):
                if old and new and old != new:
                    return False
        return True

    def offer(self, info, room, owner, now, *, preview=False, response_url=""):
        """Only verified profile previews and matched primary rooms reach here."""
        if not self.accepts(room, owner):
            return
        info.room_id = _broadcast(room) or self.target.broadcast
        info.author_id = _uid(owner) or self.target.author
        info.aix_web_id = _web(info.page_url) or self.target.web
        info.aix_profile_id = _field(owner, "sec_uid", "secUid") or self.target.profile
        if not self.automatic:
            self.main = info
            self.until = now
            return
        if preview:
            self.preview = self._merge(self.preview, info)
            # A profile may lack a usable web_rid initially. Let a subsequent
            # profile response supply it, but never poll indefinitely.
            self.until = min(self.until, now + (10.0 if self.background else 3.5))
            return

        self.main = self._merge(self.main, info)
        self.entered |= urlparse(response_url).path.rstrip("/") == "/webcast/room/web/enter"
        # A low-bandwidth SSR response often precedes the desktop player data.
        # Repeated snapshots must never keep moving the cutoff into the future.
        self.until = min(self.until, now + (8.0 if self.background else 2.5))
        variants = self.main.aix_candidates
        # A single line marked "origin" may still be a 360p profile clip.
        # A recheck keeps listening for the full ladder in that case.
        ladder = {c.quality for c in variants if c.quality in highest._RANK}
        if self.entered and ladder & {"OD", "4K"} and (not self.background or len(ladder) > 1):
            self.until = min(self.until, now + (0.9 if self.background else 0.25))

    @staticmethod
    def _merge(first, second):
        if first is None:
            return second
        # Prefer a clearly labelled primary if every probe fails. Compare all
        # verified variants later, even if a URL has since acquired a better label.
        if _rank(second) > _rank(first):
            first, second = second, first
        for key in ("room_id", "author_id", "aix_profile_id", "aix_web_id",
                    "anchor", "avatar", "live_started_at", "start_time_source"):
            if not getattr(first, key):
                setattr(first, key, getattr(second, key))
        # Repeated page snapshots do not add duplicate probe requests.
        first.aix_candidates = list(dict.fromkeys(first.aix_candidates + second.aix_candidates))
        return first

    def finish(self):
        info = self.main or self.preview
        if info is None:
            return None
        if self.main and self.preview and info.room_id and info.room_id == self.preview.room_id:
            if info.aix_web_id and info.aix_web_id == self.preview.aix_web_id:
                info.aix_candidates = list(dict.fromkeys(info.aix_candidates + self.preview.aix_candidates))
        info.aix_room_partial = self.automatic and (not self.main or not self.entered)
        return info
