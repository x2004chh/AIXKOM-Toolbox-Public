"""Offline regression tests against the actual staged adapter and its event loop."""
import json
import unittest
from unittest.mock import patch

from app.adapters import douyin_cdp as cdp, highest
from app.adapters.base import StreamAccessRequired, StreamOffline, StreamResolveError
from app.adapters.room_match import RoomTarget

WEB = "https://live.douyin.com/123456789"
OTHER = "https://live.douyin.com/987654321"
PROFILE = "https://www.douyin.com/user/verified"
PROFILE_API = "https://www.douyin.com/aweme/v1/web/user/profile/other/"
SHARE = "https://v.douyin.com/example/"
SESSION = "7812345678901234567"
REFLOW = "https://webcast.amemv.com/douyin/webcast/reflow/" + SESSION
ENTER = "https://live.douyin.com/webcast/room/web/enter/?web_rid=123456789"
MAIN = "https://pull.douyincdn.com/live/main.flv"
PREVIEW = "https://pull.douyincdn.com/live/preview.flv"
WRONG = "https://pull.douyincdn.com/live/recommended.flv"


def room(url=MAIN, sid=SESSION, nickname="主房", **fields):
    return {"id_str": sid, "status": 2, "owner": {"nickname": nickname},
            "stream_url": {"flv_pull_url": {"ORIGIN": url}}, **fields}


def payload(*rows):
    return {"data": {"data": list(rows), "similar_rooms": [
        {"room": room(WRONG, str(90000 + i), "推荐" + str(i))} for i in range(12)]}}


def event(method, **kwargs):
    return {"method": method, "params": kwargs}


def nav(url):
    return event("Page.frameNavigated", frame={"url": url})


def response(data, url=ENTER):
    return [event("Network.responseReceived", requestId="fixture",
                  response={"url": url, "status": 200}, type="XHR"),
            event("Network.loadingFinished", requestId="fixture"), ("body", data)]


def profile(available=1, **fields):
    return {"user": {"sec_uid": "verified", "uid": "111", "live_status": available,
                     "web_rid": "123456789", "room_data": room(PREVIEW), **fields}}


class Events:
    def __init__(self, events):
        self.events = iter(events)
        self.ids = {}
        self.nav = []

    def send(self, raw):
        msg = json.loads(raw)
        self.ids[msg["method"]] = msg["id"]
        if msg["method"] == "Page.navigate":
            self.nav.append(msg["params"]["url"])

    def recv(self, timeout):
        if "Network.getCookies" in self.ids:
            return json.dumps({"id": self.ids.pop("Network.getCookies"), "result": {"cookies": []}})
        item = next(self.events)
        if isinstance(item, tuple):
            name, value = item
            if name == "body":
                return json.dumps({"id": self.ids["Network.getResponseBody"],
                                   "result": {"body": json.dumps(value)}})
            return json.dumps({"id": self.ids["Runtime.evaluate"],
                               "result": {"result": {"value": value}}})
        return json.dumps(item)


class RoomTests(unittest.TestCase):
    def capture(self, steps, page=WEB):
        self.socket = Events(steps)
        self.options = []
        def probes(items, *_):
            self.options.extend(c.url for c in items)
            return {}
        with patch("websockets.sync.client.connect") as connect, \
             patch.object(cdp, "apply_task_headers", return_value={}), \
             patch.object(highest, "_probes", side_effect=probes):
            connect.return_value.__enter__.return_value = self.socket
            return cdp._capture("fixture", page, timeout=1)["info"]

    def test_real_shape_one_primary_and_twelve_recommendations(self):
        for reverse in (False, True):
            data = payload(room())
            if reverse:
                data["data"] = dict(reversed(list(data["data"].items())))
            result = self.capture(response(data))
            self.assertEqual((result.anchor, result.room_id, result.url), ("主房", SESSION, MAIN))
            self.assertEqual(self.options, [MAIN])

    def test_offline_main_wins_over_live_recommendations(self):
        with self.assertRaises(StreamOffline):
            self.capture(response(payload({"status": 4, "id_str": SESSION})))
        self.assertFalse(self.options)

    def test_no_unverified_player_or_recommended_stream(self):
        for data in [payload(), {"data": {"similarRooms": [{"room": room(WRONG)}]}},
                     {"data": {"recommend": {"data": [room(WRONG)]}}},
                     {"feed": [room(WRONG)]}, payload(room(stream_url={}))]:
            with self.assertRaises(StreamResolveError) as error:
                self.capture(response(data) + [event("Network.responseReceived", requestId="preload",
                    response={"url": WRONG, "status": 200, "mimeType": "video/x-flv"})])
            self.assertNotIsInstance(error.exception, StreamOffline)
            self.assertFalse(self.options)

    def test_redirect_or_response_for_another_room(self):
        for steps in ([nav(OTHER)] + response(payload(room(WRONG)), ENTER.replace("123456789", "987654321")),
                      response(payload(room(WRONG)), ENTER.replace("123456789", "987654321")),
                      response(payload(room(WRONG, owner={"web_rid": "987654321"}))),
                      response(payload(room(WRONG)), "https://example.com/webcast/room/web/enter/?web_rid=123456789")):
            with self.assertRaises(StreamResolveError):
                self.capture(steps)

    def test_ambiguous_primary_requires_exact_identity(self):
        with self.assertRaises(StreamResolveError):
            self.capture(response(payload(room(WRONG), room())))
        result = self.capture(response(payload(room(WRONG), room(owner={"webRid": "123456789"}))))
        self.assertEqual(result.url, MAIN)

    def test_short_url_locks_reflow_session_before_redirect(self):
        chain = [event("Network.requestWillBeSent", type="Document",
                       redirectResponse={"url": REFLOW}, request={"url": WEB}), nav(WEB)]
        with self.assertRaises(StreamResolveError):
            self.capture(chain + response(payload(room(WRONG, sid="123456"))), SHARE)
        result = self.capture(chain + response(payload(room(WRONG, sid="123456"), room())), SHARE)
        self.assertEqual((result.room_id, result.url, result.monitor_page), (SESSION, MAIN, WEB))

    def test_reflow_session_is_not_permanent_web_id(self):
        result = self.capture([nav(REFLOW), nav(WEB)] + response(payload(room())), SHARE)
        self.assertEqual(result.monitor_page, WEB)
        self.assertEqual(self.capture(response(payload(room(sid="99999")))).room_id, "99999")

    def test_ssr_explicit_main_slot_and_never_overwrite_selected(self):
        first = {"roomStore": {"roomInfo": {"room": room(web_rid="123456789")}}}
        steps = [event("Page.loadEventFired"), ("snapshot", {
            "url": WEB, "router": first, "next": {"room": room(WRONG, web_rid="123456789")}})]
        self.assertEqual(self.capture(steps).url, MAIN)
        self.assertIsNone(RoomTarget(WEB).select({"room": room()}, WEB))

    def test_profile_upgrade_uses_only_matching_session(self):
        steps = response(profile(), PROFILE_API) + [nav(WEB)]
        for data in [payload(room(WRONG, sid="99999")),
                     payload(room(WRONG, owner={"sec_uid": "other"})),
                     payload(room(WRONG, owner={"uid": "222"})), payload()]:
            result = self.capture(steps + response(data), PROFILE)
            self.assertEqual((result.url, result.monitor_page), (PREVIEW, PROFILE))
            self.assertNotIn(WRONG, self.options)
        data = payload(room(owner={"uid": "111", "sec_uid": "verified"}))
        data["data"]["user"] = profile()["user"]
        result = self.capture(steps + response(data), PROFILE)
        self.assertEqual((result.url, result.monitor_page), (MAIN, PROFILE))
        self.assertCountEqual(self.options, [MAIN, PREVIEW])

    def test_profile_mismatch_never_follows_another_owner(self):
        for data in [profile(room_data=room(WRONG, owner={"uid": "222"})),
                     profile(sec_uid="other"), profile(room_data=room(WRONG, owner={"sec_uid": "other"}))]:
            with self.assertRaises(StreamResolveError):
                self.capture(response(data, PROFILE_API), PROFILE)
            self.assertEqual(self.socket.nav, [PROFILE])

    def test_profile_offline_and_login_challenge_unchanged(self):
        with self.assertRaises(StreamOffline):
            self.capture(response(profile(available=0), PROFILE_API), PROFILE)
        with self.assertRaises(StreamAccessRequired):
            self.capture([event("Page.loadEventFired"), ("snapshot", {"verification_required": True})])

    def test_weak_720p_main_is_kept_over_higher_recommendation(self):
        only = room(stream_url={"flv_pull_url": {"HD1": MAIN}})
        result = self.capture(response(payload(only)))
        self.assertEqual((result.quality, result.url), ("HD", MAIN))
        self.assertEqual(self.options, [MAIN])


if __name__ == "__main__":
    unittest.main()
