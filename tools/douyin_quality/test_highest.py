"""Offline fixtures. No browser, cookies, real media or network are used."""
import json
import subprocess
import sys
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch


if __name__ == "__main__" and "--standalone" in sys.argv:
    # Recreate the recorder layout in a temporary directory for a source checkout.
    import os
    import shutil
    import tempfile
    from pathlib import Path
    dll = Path(sys.argv.pop(sys.argv.index("--standalone") + 1)).resolve(strict=True)
    sys.argv.remove("--standalone")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "native").mkdir()
        shutil.copyfile(dll, root / "native/aixkom_record_policy.dll")
        backend = root / "vendor/fixture/backend"
        folder = backend / "app/adapters"
        folder.mkdir(parents=True)
        for name in ("highest.py", "policy.py"):
            shutil.copyfile(Path(__file__).with_name(name), folder / name)
        (folder / "base.py").write_text("def check_recording_cancelled(): pass\n", encoding="utf8")
        for package in (folder, folder.parent):
            (package / "__init__.py").touch()
        env = dict(os.environ, PYTHONPATH=str(backend))
        sys.exit(subprocess.call([sys.executable, "-B", str(Path(__file__).resolve())], env=env))

from app.adapters import highest as q

FLV = "https://pull.douyincdn.com/live/test.flv?sig=one"
HLS = "https://pull.douyinliving.com/live/test.m3u8"


def info(requested="OD"):
    return SimpleNamespace(requested_quality=requested, quality="HD", url=FLV, kind="flv",
                           ext="flv", headers={"Cookie": "do-not-pass", "Referer": "sensitive"})


def video(w, h, index=0, rate="30/1", bps=None):
    return dict(index=index, codec_type="video", width=w, height=h,
                avg_frame_rate=rate, bit_rate=bps)


def report(*streams, programs=None):
    return json.dumps({"streams": streams, "programs": programs or []}).encode()


def note(obj):
    return json.loads(obj.quality_note.removeprefix("AIXQ1:"))


class FakeProcess:
    def __init__(self, output, rc=0):
        self.output = output
        self.returncode = None if output is None else rc
        self.killed = False

    def communicate(self, timeout):
        if self.returncode is None:
            raise subprocess.TimeoutExpired("fixture", timeout)
        return self.output, None

    def poll(self):
        return self.returncode

    def kill(self):
        self.returncode = -1
        self.killed = True


class HighestTests(unittest.TestCase):
    def setUp(self):
        self.options = [q.Candidate(FLV, "flv", "HD"), q.Candidate(HLS, "hls", "OD")]

    def _sources(self, flv, hls):
        # Fixtures describe actual URLs. Probe launch order depends on tier.
        return patch.object(q, "_start", side_effect=lambda _, item: {FLV: flv, HLS: hls}[item.url])

    def test_collect_same_room_variants_and_backup(self):
        data = {"data": {"uhd_4K": {"main": {"hls": HLS}, "backup": [{"flv": FLV + "2"}]}}}
        source = {"flvPullUrl": {"HD1": FLV}, "hls_pull_url_map": {"origin": HLS},
                  "liveCoreSdkData": {"pullData": {"streamData": json.dumps(data)}},
                  "hls_pull_url": HLS + "?original"}
        result = q.collect({"streamUrl": source, "related": {"flvPullUrl": {"OD": FLV + "3"}}})
        by_url = {c.url: c for c in result}
        self.assertEqual(len(result), 4)
        self.assertEqual(by_url[HLS].quality, "4K")
        self.assertTrue(by_url[FLV + "2"].backup)
        self.assertNotIn("sig=one", repr(result))

    def test_only_douyin_cdn_and_no_inherited_headers(self):
        unsafe = ["file:///local", "https://127.0.0.1/x", "https://douyincdn.com.evil.tld/x",
                  "https://user:pass@pull.douyincdn.com/x", "https://pull.douyincdn.com:1234/x",
                  FLV + "\r\nmalformed", "https://[broken", "https://evil\\@douyincdn.com/live"]
        self.assertEqual(q.collect({"stream_url": {"flv_pull_url": {"origin": unsafe}}}), [])
        with patch.object(q.subprocess, "Popen", return_value=FakeProcess(report(video(360, 640)))) as spawn:
            r = q.choose(info(), [], "verified-ffprobe")
        command = spawn.call_args.args[0]
        self.assertEqual(command[-1], FLV)
        self.assertNotIn("do-not-pass", str(spawn.call_args))
        self.assertNotIn("sensitive", str(spawn.call_args))
        self.assertLessEqual(set(spawn.call_args.kwargs["env"]), {"SystemRoot"})
        if sys.platform == "win32":
            self.assertTrue(spawn.call_args.kwargs["env"]["SystemRoot"])
        self.assertNotIn("file", command[command.index("-protocol_whitelist") + 1])
        self.assertNotIn(FLV, r.quality_note)

    def test_same_size_prefers_fps_over_bitrate_in_both_directions(self):
        audio = {"index": 1, "codec_type": "audio"}
        for rate in ("30/1", "30000/1001"):
            for reverse in (True, False):
                slow = FakeProcess(report(video(1088, 1920, rate="22/1", bps=5500000), audio))
                fast = FakeProcess(report(video(1088, 1920, rate=rate, bps=2200000), audio))
                with self._sources(fast, slow) if reverse else self._sources(slow, fast):
                    result = q.choose(info(), self.options, "ffprobe")
                self.assertEqual(result.url, FLV if reverse else HLS)
                self.assertGreater(note(result)["fps"], 29)

    def test_hls_same_size_keeps_30fps_with_its_audio(self):
        data = report(video(720, 1280, rate="22", bps=4500000), {"index": 1, "codec_type": "audio"},
                      video(720, 1280, 2, "30", 2000000), {"index": 3, "codec_type": "audio"},
                      video(720, 1280, 4, "60", 6000000),
                      programs=[{"streams": [{"index": i} for i in indices]} for indices in ((0,1),(2,3),(4,))])
        result = q._measure(data, True)
        self.assertEqual((result.fps, result.video, result.audio), (30, 2, 3))

    def test_cadence_noise_and_non_video_timebase_do_not_win(self):
        m = lambda fps, kbps: q.Measurement(720, 1280, fps, kbps, None, None, True)
        self.assertGreater(m(29.97, 3200).score(), m(30, 2200).score())
        self.assertGreater(m(30, 2200).score(), m(1000, 5500).score())
        self.assertFalse(q.is_upgrade(m(29.97, 3200), m(30, 3200)))
        self.assertFalse(q.is_upgrade(m(30, 2000), m(22, 9000)))
        self.assertTrue(q.is_upgrade(m(22.001, 5000), m(29.97, 2300)))
        self.assertTrue(q.is_upgrade(m(22.001, None), m(30, None)))

    def test_recorded_cadence_uses_pts_over_claimed_framerate(self):
        track = dict(video(720, 1280, rate="30/1"), nb_read_packets=66)
        stamps = [dict(stream_index=0, pts_time=str(i / 22)) for i in reversed(range(66))]
        data = dict(streams=[track], packets=stamps)
        self.assertAlmostEqual(q._local_packets(json.dumps(data)).fps, 22)
        data["packets"] = stamps[:8]
        self.assertIsNone(q._local_packets(json.dumps(data)))

    def test_cross_protocol_pixel_priority_then_bitrate(self):
        for secondary in (video(2160, 3840, bps="5000000"), video(1080, 1920, bps="15000000")):
            with self._sources(
                    FakeProcess(report(video(1080, 1920, bps="10000000"))),
                    FakeProcess(report(secondary))):
                result = q.choose(info(), self.options, "ffprobe")
            self.assertEqual((result.url, result.kind, result.ext), (HLS, "hls", "ts"))
            self.assertEqual(note(result)["bitrate_kbps"], int(secondary["bit_rate"]) // 1000)
            self.assertFalse(note(result)["partial"])
            self.assertIsNone(result.aix_video_index)

    def test_hls_selects_video_and_audio_from_same_program(self):
        obj = info()
        obj.url, obj.kind, obj.ext = HLS, "hls", "ts"
        data = report(video(720, 1280), {"index": 1, "codec_type": "audio"},
                      {"index": 2, "codec_type": "audio"}, video(2160, 3840, 3, "60000/1001"),
                      programs=[{"streams": [{"index": 0}, {"index": 1}]},
                                {"streams": [{"index": 2}, {"index": 3}],
                                 "tags": {"variant_bitrate": "12500000"}}])
        with patch.object(q, "_start", return_value=FakeProcess(data)):
            q.choose(obj, [], "ffprobe")
        self.assertEqual((obj.aix_video_index, obj.aix_audio_index), (3, 2))
        self.assertEqual(note(obj)["fps"], 59.94)
        self.assertEqual(note(obj)["bitrate_kbps"], 12500)
        obj.requested_quality = "SD"
        with patch.object(q, "_start", return_value=FakeProcess(data)) as start:
            q.choose(obj, self.options, "ffprobe")
        self.assertEqual(start.call_count, 1)
        self.assertEqual(note(obj)["width"], 720)
        self.assertIsNone(obj.aix_video_index)

    def test_slower_blu_ray_keeps_time_within_room_deadline(self):
        clock = [0.]
        class Buffered(FakeProcess):
            def communicate(self, timeout):
                clock[0] += timeout
                if clock[0] < 3.6:
                    raise subprocess.TimeoutExpired("fixture", timeout)
                self.returncode = 0
                return report(video(1080, 1920)), None
        for quality in ("OD", "蓝光 1080P", "origin_h265", "uhd_4K", "FULL_HD1"):
            clock[0] = 0.
            slow = Buffered(None)
            with patch.object(q.time, "monotonic", side_effect=lambda: clock[0]), \
                 self._sources(FakeProcess(report(video(720,1280))), slow):
                result = q.choose(info(), [q.Candidate(HLS, "hls", quality)], "ffprobe")
            self.assertFalse(slow.killed)
            self.assertLess(clock[0], q._STARTUP_TOTAL)
            self.assertEqual(note(result)["width"], 1080)

    def test_no_silent_alternative_when_a_complete_stream_exists_and_prefer_label_on_tie(self):
        audio = {"index":1, "codec_type":"audio"}
        for second, expected in [
                (report(video(2160, 3840)), FLV),
                (report(video(1080, 1920), audio), HLS)]:
            with self._sources(FakeProcess(report(video(1080,1920), audio)), FakeProcess(second)):
                result = q.choose(info(), self.options, "ffprobe")
            self.assertEqual(result.url, expected)
            self.assertEqual(note(result)["width"],1080)

    def test_player_only_and_low_resolution_are_recordable(self):
        obj = info()
        obj.quality = "player"
        with patch.object(q, "_start", return_value=FakeProcess(report(video(360, 640, rate="0/0")))):
            q.choose(obj, [], "ffprobe")
        self.assertEqual(obj.url, FLV)
        self.assertEqual(note(obj), dict(width=360, height=640, fps=None, bitrate_kbps=None, partial=True))

    def test_bad_metadata_and_unavailable_tool_preserve_original(self):
        for fail in (OSError(), FakeProcess(b"bad-json"), FakeProcess(b'{"streams":[null]}'),
                     FakeProcess(report(video(0, 0))), FakeProcess(report(video(4096, 2160)), 1)):
            second = fail if isinstance(fail, OSError) else FakeProcess(fail.output, fail.returncode)
            with patch.object(q, "_start", side_effect=[fail, second]):
                result = q.choose(info(), self.options, "ffprobe")
            self.assertEqual((result.url, result.quality), (FLV, "HD"))
            self.assertTrue(note(result)["partial"])
            self.assertIsNone(note(result)["width"])

    def test_timeout_uses_completed_alternative_and_stops_slow_process(self):
        slow = FakeProcess(None)
        with self._sources(slow, FakeProcess(report(video(480, 854)))), \
             patch.object(q, "_PER_URL", 0):
            result = q.choose(info(), self.options, "ffprobe")
        self.assertTrue(slow.killed)
        self.assertEqual(result.url, HLS)
        self.assertTrue(note(result)["partial"])

    def test_cancellation_and_total_deadline_release_global_slots(self):
        candidates = [q.Candidate(FLV + str(n), "flv", "OD") for n in range(20)]
        for cancel in (True, False):
            running = []
            def launch(*args):
                proc = FakeProcess(None)
                running.append(proc)
                return proc
            def stop():
                if cancel and running:
                    raise InterruptedError()
            with patch.object(q, "_start", side_effect=launch), patch.object(q, "_STARTUP_TOTAL", 0.02), \
                 patch.object(q, "check_recording_cancelled", side_effect=stop):
                if cancel:
                    with self.assertRaises(InterruptedError):
                        q.choose(info(), candidates, "ffprobe")
                else:
                    result = q.choose(info(), candidates, "ffprobe")
                    self.assertEqual(result.url, FLV)
            self.assertEqual(len(running), q._LIMIT)
            self.assertTrue(all(p.killed for p in running))

    def test_original_backup_before_weak_profile_and_primary_low_variants(self):
        obj = info()
        obj.quality = "unknown"
        obj.aix_room_partial = True
        alternatives = [q.Candidate(FLV + str(n), "flv", "HD") for n in range(8)]
        alternatives += [q.Candidate(HLS, "hls", "OD", backup=True),
                         q.Candidate(HLS, "hls", "unknown")]
        audio = {"index": 1, "codec_type": "audio"}
        urls = []
        def start(_, item):
            urls.append(item.url)
            return FakeProcess(report(video(1080, 1920) if item.url == HLS else video(360, 640), audio))
        with patch.object(q, "_start", side_effect=start):
            q.choose(obj, alternatives, "ffprobe")
        self.assertEqual(urls[0], HLS)
        self.assertEqual(urls.count(HLS), 1)
        self.assertEqual(obj.quality, "OD")
        self.assertEqual(obj.aix_measurement.width, 1080)
        self.assertEqual((obj.aix_probe_count, obj.aix_candidate_count), (10, 10))
        self.assertTrue(obj.aix_partial)
        self.assertTrue(note(obj)["partial"])

    def test_recheck_after_low_first_capture_and_slow_highest(self):
        clock = [0.0]
        audio = {"index": 1, "codec_type": "audio"}
        class Buffered(FakeProcess):
            def communicate(self, timeout):
                clock[0] += timeout
                if self.killed:
                    return b"", None
                if clock[0] < 4.4:
                    raise subprocess.TimeoutExpired("fixture", timeout)
                self.returncode = 0
                return report(video(1080, 1920), audio), None
        def run():
            clock[0] = 0.0
            low = FakeProcess(report(video(360, 640, rate="15/1"), audio))
            with patch.object(q.time, "monotonic", side_effect=lambda: clock[0]), \
                 self._sources(low, Buffered(None)):
                return q.choose(info(), self.options, "ffprobe")
        current = run()
        self.assertTrue(current.aix_partial)
        self.assertEqual(current.aix_probe_count, 1)
        self.assertEqual(current.aix_measurement.width, 360)
        with q.rechecking():
            proposed = run()
        self.assertLess(clock[0], q._RECHECK_TOTAL)
        self.assertFalse(proposed.aix_partial)
        self.assertEqual(proposed.aix_probe_count, 2)
        self.assertEqual(proposed.aix_measurement.width, 1080)
        self.assertTrue(q.is_upgrade(current, proposed))
        self.assertFalse(q.is_upgrade(proposed, current))
        self.assertFalse(q.is_rechecking())
        current.requested_quality = "SD"
        self.assertFalse(q.is_upgrade(current, proposed))

    def test_rechecking_is_local_and_never_takes_last_slot(self):
        statuses = []
        children = []
        def start(*_):
            children.append(FakeProcess(None))
            return children[-1]
        def stop():
            if children:
                raise InterruptedError()
        with self.assertRaises(InterruptedError), q.rechecking():
            with q.rechecking():
                self.assertTrue(q.is_rechecking())
                thread = threading.Thread(target=lambda: statuses.append(q.is_rechecking()))
                thread.start()
                thread.join()
            self.assertTrue(q.is_rechecking())
            with patch.object(q, "_start", side_effect=start), \
                 patch.object(q, "check_recording_cancelled", side_effect=stop):
                q.choose(info(), [q.Candidate(FLV + str(x), "flv", "HD") for x in range(9)], "ffprobe")
        self.assertEqual(len(children), q._LIMIT-1)
        self.assertTrue(all(child.killed for child in children))
        self.assertEqual(statuses, [False])
        self.assertFalse(q.is_rechecking())
        for _ in range(q._LIMIT-1):
            self.assertTrue(q._acquire(True))
        self.assertFalse(q._acquire(True))
        self.assertTrue(q._acquire(False))
        self.assertFalse(q._acquire(False))
        q._release(False)
        for _ in range(q._LIMIT-1):
            q._release(True)

    def test_no_switch_on_downgrade_silence_or_minor_fluctuations(self):
        def m(w=720, h=1280, fps=30, bps=1500, sound=True):
            return q.Measurement(w, h, fps, bps, None, None, sound)
        for candidate in (None, m(), m(724, 1288), m(360, 640, bps=5000),
                          m(1080, 1920, 15), m(1080, 1920, sound=False),
                          m(fps=25, bps=4000), m(bps=2080), m(fps=None, bps=6000),
                          m(fps=60, bps=700)):
            self.assertFalse(q.is_upgrade(m(), candidate), candidate)
        self.assertFalse(q.is_upgrade(None, m()))
        self.assertTrue(q.is_upgrade(m(fps=25), m()))
        self.assertTrue(q.is_upgrade(m(), m(1080, 1920)))
        self.assertTrue(q.is_upgrade(m(fps=15), m()))
        self.assertTrue(q.is_upgrade(m(), m(bps=2750)))
        self.assertTrue(q.is_upgrade(m(sound=False), m()))

    def test_local_candidate_must_have_actual_packets(self):
        aud = {"index": 1, "codec_type": "audio"}
        vid = video(1080, 1920)
        self.assertIsNone(q._local_packets(report(vid, aud)))
        self.assertIsNone(q._local_packets(report(vid, dict(aud, nb_read_packets="24"))))
        vid["nb_read_packets"] = "39"
        self.assertFalse(q._local_packets(report(vid, dict(aud, nb_read_packets="0"))).has_audio)
        with patch.object(q.os.path, "isfile", return_value=True), \
             patch.object(q.subprocess, "Popen", return_value=FakeProcess(
                 report(vid, dict(aud, nb_read_packets="51")))) as run:
            self.assertIsNone(q.measure_local("ffprobe", "https://example.invalid/file.mp4"))
            self.assertIsNone(q.measure_local("ffprobe", "nested.m3u8"))
            result = q.measure_local("ffprobe", "staged.mp4")
        self.assertTrue(result.has_audio)
        self.assertEqual((result.width, result.height), (1080, 1920))
        self.assertEqual(run.call_count, 1)
        args = run.call_args.args[0]
        self.assertEqual(args[args.index("-protocol_whitelist")+1], "file")
        self.assertIn("-count_packets", args)

    def test_local_probe_cancelled_reaps_process(self):
        child = FakeProcess(None)
        with patch.object(q.os.path, "isfile", return_value=True), \
             patch.object(q.subprocess, "Popen", return_value=child), \
             patch.object(q, "check_recording_cancelled", side_effect=[None, InterruptedError()]):
            with self.assertRaises(InterruptedError):
                q.measure_local("ffprobe", "staged.mp4")
        self.assertTrue(child.killed)


if __name__ == "__main__":
    unittest.main()
