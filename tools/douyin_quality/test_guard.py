"""Regression tests for the watch loop, without network, account or task changes."""
import json
import threading
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from app.adapters import highest
from app.adapters.base import StreamInfo, StreamAccessRequired, record_check_stop
from app.models import RecordTask
from app.services import quality_guard as g

PROFILE = "https://www.douyin.com/user/abc"
WEB = "https://live.douyin.com/12345678"


def candidate(width=360):
    obj = StreamInfo(url="https://pull.douyincdn.com/test.flv", platform="douyin",
                     room_id="1234567812345678", author_id="10", page_url=WEB)
    obj.aix_web_id, obj.aix_profile_id = "12345678", "abc"
    obj.aix_measurement = highest.Measurement(width, width*16//9, 30, 1000, None, None, True)
    return obj


class GuardTest(unittest.TestCase):
    def setUp(self):
        self.task = RecordTask(url=PROFILE, anchor="fixture", format="mp4", resolution="原画",
                               recording_mode="stream", segment=0, record_danmaku=0)
        self.owner = SimpleNamespace(info=candidate(), stop_flag=threading.Event(), has_media=True,
                                     task_id=3, sidecars=None, current_output=None)
        self.guard = g.Guard(self.owner)

    def test_identity(self):
        self.assertTrue(g._same_broadcast(self.owner.info, candidate()))
        for field in ("aix_web_id", "author_id", "room_id", "aix_profile_id", "platform", "live"):
            other = candidate()
            setattr(other, field, "conflict" if field != "live" else False)
            self.assertFalse(g._same_broadcast(self.owner.info, other), field)
        self.owner.info.live_started_at = 1200000123
        other = candidate()
        other.live_started_at = 1200000125
        self.assertFalse(g._same_broadcast(self.owner.info, other))

    def test_sparse_preview(self):
        self.owner.info.room_id = self.owner.info.author_id = ""
        self.assertTrue(g._same_broadcast(self.owner.info, candidate(1080)))
        self.owner.info.aix_web_id = ""
        self.assertFalse(g._same_broadcast(self.owner.info, candidate(1080)))

    def test_context_reset_and_target(self):
        def simulate(url, headers, resolution):
            self.assertEqual(url, PROFILE)
            self.assertIs(record_check_stop.get(), self.guard.cancel)
            self.assertTrue(highest.is_rechecking())
            raise StreamAccessRequired("test")
        with patch.object(g, "resolve", side_effect=simulate), self.assertRaises(StreamAccessRequired):
            g._refresh(self.task, self.guard.cancel)
        self.assertFalse(highest.is_rechecking())
        self.assertIsNone(record_check_stop.get())

    def test_only_verified_desktop_fallback(self):
        for match in (True, False):
            proposed = candidate(1080)
            if not match:
                proposed.author_id = "other"
            low = candidate()
            with patch.object(g, "_refresh", side_effect=[low, proposed]) as refresh:
                self.assertTrue(g._checks.acquire(blocking=False))
                self.guard._observe(self.task, None)
                self.assertEqual(refresh.call_count, 2)
                self.assertEqual(refresh.call_args_list[1].args[0].url, WEB)
                self.assertEqual(self.task.url, PROFILE)
                self.assertIs(self.guard.result[1], proposed if match else low)

    def test_preview_starts_early_recheck(self):
        with patch.object(g.time, "monotonic", return_value=0):
            self.assertEqual(g.Guard(self.owner).next_check, 3)
            self.owner.info = candidate(1080)
            self.assertEqual(g.Guard(self.owner).next_check, g.INITIAL_DELAY)

    def test_backoff(self):
        self.assertLess(g._interval(None, True, 0), g._interval(None, True, 5))
        self.assertEqual(g._interval(None, True, 5), g._interval(None, True, 99))
        self.assertEqual(g._interval(candidate(1080).aix_measurement, False, 0), 300)

    def test_manual_danmaku_segment_and_mumu_excluded(self):
        self.assertTrue(g.eligible(self.task))
        for change in (dict(record_danmaku=1), dict(segment=15), dict(resolution="高清"),
                       dict(format="mp3"), dict(recording_mode="mumu")):
            self.assertFalse(g.eligible(self.task.model_copy(update=change)))

    def test_inflight_cancel_cannot_promote(self):
        started = threading.Event()
        def slow(task, stop):
            started.set()
            self.assertTrue(stop.wait(3))
            return candidate(1080)
        self.guard.next_check = 0
        with patch.object(g, "_refresh", side_effect=slow):
            self.guard.tick(self.task)
            self.assertTrue(started.wait(1))
            self.guard.close()
            self.guard.worker.join(2)
            self.assertIsNone(self.guard.trial)

    def test_display_wire(self):
        self.owner._patch = lambda **kwargs: setattr(self, "note", kwargs["quality_note"])
        self.guard.current = candidate(720).aix_measurement
        self.guard._update(True)
        self.assertEqual(json.loads(self.note.removeprefix("AIXQ1:")),
                         dict(width=720, height=1280, fps=30, bitrate_kbps=1000, partial=True))


if __name__ == "__main__":
    unittest.main()
