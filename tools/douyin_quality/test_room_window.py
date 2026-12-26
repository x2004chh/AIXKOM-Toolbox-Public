"""Exercise late room metadata on the built recorder's actual CDP loop, offline."""
from contextlib import nullcontext
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from test_room_match import (
    ENTER, MAIN, PREVIEW, PROFILE, PROFILE_API, SESSION, WEB, WRONG,
    Events, cdp, event, highest, nav, payload, profile, response, room,
)


class TimedEvents(Events):
    def __init__(self, rows):
        super().__init__(rows)
        self.now = 0.0

    def recv(self, timeout):
        if "Network.getCookies" not in self.ids:
            self.now += .05
        return super().recv(timeout)


class RoomWindowTests(unittest.TestCase):
    def capture(self, steps, *, page=WEB, review=False, resolution="原画",
                cancel_after=None, saved=False, timeout=25):
        self.socket = ws = TimedEvents(steps)
        self.options = []

        def probe(items, *_):
            self.options.extend(c.url for c in items)
            sizes = {MAIN: (1080, 1920)}
            return {c.url: highest.Measurement(*sizes.get(c.url, (360, 640)),
                                               30, 3000, None, None, True)
                    for c in items}

        def cancel():
            if cancel_after is not None and ws.now >= cancel_after:
                raise InterruptedError("stop")

        with patch("websockets.sync.client.connect") as connect, \
             patch.object(cdp, "apply_task_headers", return_value={}) as ordinary, \
             patch("app.adapters.browser_login.apply_profile_headers", return_value={}) as logged, \
             patch.object(cdp, "time", SimpleNamespace(monotonic=lambda: ws.now)), \
             patch.object(cdp, "check_recording_cancelled", side_effect=cancel), \
             patch.object(highest, "_probes", side_effect=probe), \
             (highest.rechecking() if review else nullcontext()):
            connect.return_value.__enter__.return_value = ws
            result = cdp._capture("fixture", page, timeout=timeout, resolution=resolution,
                                  use_saved_session=saved)["info"]
        self.assertEqual(logged.call_count, int(saved))
        self.assertEqual(ordinary.call_count, int(not saved))
        return result

    def test_profile_waits_longer_when_recording_is_already_running(self):
        steps = response(profile(), PROFILE_API) + [nav(WEB)] + [{}] * 95 + response(payload(room()))
        self.assertEqual(self.capture(steps, page=PROFILE).url, MAIN)
        late = response(profile(), PROFILE_API) + [nav(WEB)] + [{}] * 150 + response(payload(room()))
        self.assertEqual(self.capture(late, page=PROFILE).url, PREVIEW)
        self.assertLess(self.socket.now, 6)
        self.assertEqual(self.capture(late, page=PROFILE, review=True).url, MAIN)
        result = self.capture(steps, page=PROFILE, review=True, saved=True)
        self.assertEqual(self.socket.nav, [PROFILE, WEB])
        self.assertCountEqual(self.options, [PREVIEW, MAIN])
        self.assertEqual(result.url, MAIN)
        self.assertEqual(result.room_id, SESSION)
        self.assertEqual(result.author_id, "111")
        self.assertEqual(result.aix_profile_id, "verified")
        self.assertEqual(result.aix_web_id, "123456789")

    def test_sparse_360p_profile_progresses_to_complete_same_owner_room(self):
        preview = room(sid="", stream_url={"hls_pull_url": PREVIEW})
        steps = response(profile(room_data=preview), PROFILE_API) + [nav(WEB)]
        low = room(sid="", stream_url={"flv_pull_url": {"SD2": PREVIEW}})
        steps += response(payload(low)) + [{}] * 90
        full = room(sid="", room_id_str=SESSION, owner={"uid": "111", "sec_uid": "verified"})
        result = self.capture(steps + response(payload(full)), page=PROFILE, review=True)
        self.assertEqual(result.room_id, SESSION)
        self.assertEqual(result.url, MAIN)
        self.assertEqual(result.quality, "OD")
        self.assertCountEqual(self.options, [PREVIEW, MAIN])

    def test_late_web_rid_still_navigates_to_primary_room(self):
        earlier = profile(web_rid="")
        steps = response(earlier, PROFILE_API) + response(profile(), PROFILE_API)
        result = self.capture(steps + [nav(WEB)] + response(payload(room())), page=PROFILE)
        self.assertEqual(self.socket.nav, [PROFILE, WEB])
        self.assertEqual(result.url, MAIN)

    def test_sparse_ssr_never_overrides_delayed_room_api(self):
        low = room(web_rid="123456789", stream_url={"flv_pull_url": {"SD2": PREVIEW}})
        steps = [event("Page.loadEventFired"), ("snapshot", {"url": WEB, "router": {"room": low}})]
        result = self.capture(steps + [{}] * 15 + response(payload(room())))
        self.assertEqual(result.url, MAIN)
        self.assertCountEqual(self.options, [PREVIEW, MAIN])
        self.assertFalse(result.aix_room_partial)

    def test_single_origin_label_does_not_end_background_collection(self):
        steps = response(payload(room(PREVIEW))) + [{}] * 60 + response(payload(room()))
        self.assertEqual(self.capture(steps).url, MAIN)
        result = self.capture(steps, review=True)
        self.assertEqual(result.url, MAIN)
        self.assertCountEqual(self.options, [MAIN, PREVIEW])

    def test_ignore_late_conflicting_session_owner_or_recommendation(self):
        low = room(owner={"uid": "111", "sec_uid": "verified"},
                   stream_url={"flv_pull_url": {"SD2": PREVIEW}})
        for wrong in (room(WRONG, sid="new-session"), room(WRONG, owner={"uid": "222"}),
                      room(WRONG, owner={"sec_uid": "stranger"}), room(WRONG, web_rid="111")):
            result = self.capture(response(payload(low)) + response(payload(wrong)), review=True)
            self.assertEqual(result.url, PREVIEW)
            self.assertNotIn(WRONG, self.options)
        result = self.capture(response(payload(low)) + response(payload()) +
                              response(payload(room(WRONG)), ENTER.replace("123456789", "111")))
        self.assertEqual(result.url, PREVIEW)
        self.assertEqual(self.options, [PREVIEW])

    def test_explicit_quality_and_global_deadline(self):
        steps = response(profile(), PROFILE_API) + [nav(WEB)] + [{}] * 20 + response(payload(room()))
        result = self.capture(steps, page=PROFILE, resolution="高清", review=True)
        self.assertEqual(result.url, PREVIEW)
        self.assertEqual(self.socket.nav, [PROFILE])
        result = self.capture(steps, page=PROFILE, review=True, timeout=.5)
        self.assertEqual(result.url, PREVIEW)
        self.assertTrue(result.aix_room_partial)
        self.assertLess(self.socket.now, .7)

    def test_manual_cancel_interrupts_extended_wait(self):
        with self.assertRaises(InterruptedError):
            self.capture(response(profile(), PROFILE_API) + [{}] * 200,
                         page=PROFILE, review=True, cancel_after=1.5)
        self.assertFalse(self.options)


if __name__ == "__main__":
    unittest.main()
