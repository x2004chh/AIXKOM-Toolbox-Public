"""Offline public profile regressions on the staged resolver, supervisor and API."""
import unittest
from unittest.mock import patch

from sqlmodel import create_engine
from app import db
from app.adapters.base import StreamOffline, StreamResolveError
from app.adapters.douyin_data import broadcaster_metadata
from app.models import RecordTask
from app.routers.record import Pager, list_records
from app.services import quality_guard, recorder
import test_room_match as fixture
import test_guard


OLD = "https://p3.douyinpic.com/old.jpg"
NEW = "https://p3.douyinpic.com/new.jpg"
OWNER = {"nickname": "抖音新昵称", "avatarMedium": {"urlList": [NEW]}, "uid": "111",
         "sec_uid": "verified", "web_rid": "123456789"}
STALE = dict(OWNER, nickname="旧昵称", avatarMedium={"urlList": [OLD]})


def capture(steps, page=fixture.WEB):
    return fixture.RoomTests().capture(steps, page)


class DisplayTests(unittest.TestCase):
    def test_verified_profile_outranks_old_video_fields(self):
        data = fixture.profile(**OWNER, room_data=fixture.room(fixture.PREVIEW, owner=STALE))
        steps = fixture.response(data, fixture.PROFILE_API) + [fixture.nav(fixture.WEB)]
        for extra in ([], fixture.response(fixture.payload(fixture.room(owner=STALE)))):
            info = capture(steps + extra, fixture.PROFILE)
            self.assertEqual((info.anchor, info.avatar), ("抖音新昵称", NEW))
            self.assertEqual(info.url, fixture.MAIN if extra else fixture.PREVIEW)

    def test_player_beats_earlier_or_later_static_snapshot(self):
        ssr = [fixture.event("Page.loadEventFired"),
               ("snapshot", {"router": {"room": fixture.room(owner=STALE)}})]
        primary = fixture.response(fixture.payload(fixture.room(owner=OWNER)))
        for steps in (ssr + primary, primary + ssr):
            info = capture(steps)
            self.assertEqual((info.anchor, info.avatar), ("抖音新昵称", NEW))

    def test_metadata_retained_when_verified_live_page_has_just_closed(self):
        steps = fixture.response(fixture.profile(**OWNER), fixture.PROFILE_API)
        steps += fixture.response(fixture.payload(fixture.room(status=4, owner={})))
        with self.assertRaises(StreamOffline) as err:
            capture(steps, fixture.PROFILE)
        data = err.exception.metadata
        self.assertEqual((data["anchor"], data["avatar"], data["monitor_page"]),
                         ("抖音新昵称", NEW, fixture.PROFILE))

    def test_recommendations_or_unverified_title_never_update_account(self):
        unrelated = dict(OWNER, web_rid="987654321")
        for steps in ([fixture.event("Page.loadEventFired"),
                       ("snapshot", {"url": fixture.OTHER, "shareTitle": "推荐主播的直播"})],
                      fixture.response(fixture.payload(fixture.room(owner=unrelated))),
                      fixture.response({"data": {"user": unrelated, "data": []}}),
                      fixture.response({"data": {"user": OWNER, "data": []}},
                                       fixture.ENTER.replace("123456789", "987654321")),
                      fixture.response(fixture.payload())):
            with self.assertRaises(StreamResolveError) as err:
                capture(steps)
            self.assertNotIn("anchor", err.exception.metadata)
            self.assertNotIn("avatar", err.exception.metadata)

    def test_avatar_shapes_and_malformed_input(self):
        for obj in ({"avatarMedium": {"urlList": [NEW]}}, {"avatarLarger": NEW},
                    {"avatar_thumb": {"url_list": [None, "https://[invalid", NEW]}},
                    {"avatarUrl": NEW}, {"avatar": {"url": NEW}}):
            self.assertEqual(broadcaster_metadata(obj)["avatar"], NEW)
        for bad in ("file:///not-an-avatar", "https://", "https://x@y.z/1", "data:,x"):
            self.assertFalse(broadcaster_metadata({"avatar": bad})["avatar"])


class SupervisorTests(unittest.TestCase):
    def setUp(self):
        # SQLite in memory only. Do not open the user's DB, create files or
        # initialise an HTTP listener, recorder process, network or browser.
        engine = create_engine("sqlite://")
        self.addCleanup(engine.dispose)
        self.enterContext(patch.object(db, "engine", engine))
        self.enterContext(patch.object(quality_guard, "_log"))
        RecordTask.__table__.create(engine)
        with db.session_scope() as session:
            session.add(RecordTask(id=3, anchor="旧昵称", avatar=OLD, naming_anchor="自己的备注",
                                   url=fixture.PROFILE, filename="原录像目录", status="recording"))
        self.owner = recorder.Supervisor(3)
        self.owner.info = test_guard.candidate()
        self.owner.info.anchor, self.owner.info.avatar = "旧昵称", OLD
        self.guard = quality_guard.Guard(self.owner)
        self.guard.target = fixture.PROFILE

    def public_fields(self):
        row, = list_records(Pager(1, 10))["data"]["items"]
        self.assertEqual((row["naming_anchor"], row["filename"]), ("自己的备注", "原录像目录"))
        return row["anchor"], row["avatar"]

    def test_offline_supervisor_fields_reach_record_list(self):
        def offline(*args, **kwargs):
            return capture(fixture.response(fixture.profile(available=0, **OWNER), fixture.PROFILE_API),
                           fixture.PROFILE)
        with patch.object(recorder, "resolve", side_effect=offline):
            info, _ = self.owner._resolve()
        self.assertIsNone(info)
        self.assertTrue(self.owner.resolve_offline)
        self.assertEqual(self.public_fields(), ("抖音新昵称", NEW))

    def test_empty_main_list_only_updates_bound_profile_and_preserves_status(self):
        self.owner._patch(url=fixture.WEB)
        data = fixture.payload()
        data["data"]["user"] = OWNER
        with patch.object(recorder, "resolve", side_effect=lambda *a, **kw: capture(fixture.response(data))):
            self.owner._resolve()
        self.assertFalse(self.owner.resolve_offline)
        self.assertEqual(self.public_fields(), ("抖音新昵称", NEW))

    def consider(self, **fields):
        info = test_guard.candidate()
        info.anchor, info.avatar = "抖音新昵称", NEW
        for key, value in fields.items():
            setattr(info, key, value)
        self.guard.result = self.owner.info.aix_measurement, info, "checked"
        self.guard._consider()
        self.assertIsNone(self.guard.trial)

    def test_live_updates_without_video_upgrade_and_sparse_payload_keeps_avatar(self):
        self.consider(avatar="")
        self.assertEqual(self.public_fields(), ("抖音新昵称", OLD))
        self.consider(anchor="")
        self.assertEqual(self.public_fields(), ("抖音新昵称", NEW))
        self.assertEqual(self.owner.info.avatar, NEW)

    def test_conflicting_offline_retargeted_or_cancelled_updates_ignored(self):
        for field in ("room_id", "author_id", "aix_profile_id", "aix_web_id"):
            self.consider(**{field: "other"})
        self.owner._patch(status="paused")
        self.consider()
        self.owner._patch(status="recording", url=fixture.OTHER)
        self.consider()
        self.owner._patch(url=fixture.PROFILE)
        self.guard.cancel.set()
        self.consider()
        self.assertEqual(self.public_fields(), ("旧昵称", OLD))

    def test_verified_direct_upgrade_does_not_lose_profile(self):
        info, other = test_guard.candidate(), test_guard.candidate(1080)
        info.anchor, info.avatar = "抖音新昵称", NEW
        other.anchor, other.avatar = "旧昵称", OLD
        with patch.object(quality_guard, "_refresh", side_effect=[info, other]), \
                patch.object(quality_guard.highest, "measure_local", return_value=None):
            self.assertTrue(quality_guard._checks.acquire(blocking=False))
            self.guard._observe(self.owner._load(), None)
        self.assertIs(self.guard.result[1], other)
        self.guard._consider()
        self.assertEqual(self.public_fields(), ("抖音新昵称", NEW))


if __name__ == "__main__":
    unittest.main()
