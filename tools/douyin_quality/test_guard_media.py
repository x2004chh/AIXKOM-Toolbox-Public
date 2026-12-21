"""Exercise the staged supervisor with real local FFmpeg processes and a private DB.

Run with the recorder interpreter:
  python -B test_guard_media.py <stage> <ffmpeg> <ffprobe>
No network, browser, real account, production DB or recording is used.
"""
from __future__ import annotations

from contextlib import ExitStack
from fractions import Fraction
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
from typing import NamedTuple
from unittest.mock import patch


FLAGS = getattr(subprocess, "CREATE_NO_WINDOW", 0)
PROFILE = "verified"
WEB = "123456789012"
PAGE = f"https://live.douyin.com/{WEB}"
USER = f"https://www.douyin.com/user/{PROFILE}"


class Feed(NamedTuple):
    name: str
    width: int
    fps: int
    kbps: int


LOW = Feed("low", 360, 15, 800)
HD = Feed("upgrade", 720, 30, 3200)
FPS22 = Feed("fps22", 720, 22, 3200)
FPS30 = Feed("fps30", 720, 30, 2560)
# These values describe what the resolver advertises. Some trial files below
# intentionally disagree, so the guard has to inspect the actual recording.
CASES = {
    "upgrade": (LOW, HD),
    "silent": (LOW, HD._replace(name="silent")),
    "broken": (LOW, HD._replace(name="broken")),
    "fps_upgrade": (FPS22, FPS30),
    "fps_false": (FPS22, FPS30._replace(name="false30")),
    "fps_silent": (FPS22, FPS30._replace(name="silent30")),
    "fps_interrupted": (FPS22, FPS30._replace(name="short30")),
    "fps_downgrade": (FPS30, FPS22),
}


def execute(*args):
    return subprocess.run(args, capture_output=True, check=True, timeout=35,
                          creationflags=FLAGS).stdout


def generate(ffmpeg, path, width, fps, audio=True, *, kbps=None, duration=4):
    args = [ffmpeg, "-v", "error", "-nostdin", "-f", "lavfi", "-i",
            f"testsrc2=size={width}x{width*16//9}:rate={fps}:duration={duration}"]
    if audio:
        args += ["-f", "lavfi", "-i", f"sine=frequency=440:sample_rate=48000:duration={duration}",
                 "-c:a", "aac"]
    if kbps:
        rate = f"{kbps}k"
        args += ["-b:v", rate, "-minrate", rate, "-maxrate", rate, "-bufsize", rate,
                 "-x264-params", "nal-hrd=cbr:force-cfr=1"]
    execute(*args, "-c:v", "libx264", "-preset", "ultrafast", "-threads", "2",
            "-pix_fmt", "yuv420p", "-g", str(fps), "-sc_threshold", "0", path)


def verify(ffmpeg, ffprobe, path, expected):
    tracks = json.loads(execute(
        ffprobe, "-v", "error", "-count_packets", "-show_entries",
        "stream=codec_type,width,height,nb_read_packets,avg_frame_rate,duration,bit_rate",
        "-of", "json", path))["streams"]
    video, audio = tracks
    assert (video["width"], video["height"]) == (expected.width, expected.width*16//9), (path.name, tracks)
    assert audio["codec_type"] == "audio" and int(audio["nb_read_packets"]) > 3
    assert int(video["nb_read_packets"]) > 3
    for fps in (float(Fraction(video["avg_frame_rate"])),
                int(video["nb_read_packets"]) / float(video["duration"])):
        assert abs(fps - expected.fps) < 0.5, (path.name, expected.fps, fps, video)
    execute(ffmpeg, "-v", "error", "-xerror", "-nostdin", "-threads", "2",
            "-i", path, "-f", "null", "-")
    return int(video["bit_rate"]) // 1000


def source(path, feed):
    from app.adapters.base import StreamInfo
    from app.adapters.highest import Measurement
    _, width, fps, kbps = feed
    s = StreamInfo(url=str(path), kind="flv", ext="flv", platform="douyin", live=True,
                   room_id="71234567890123", author_id="90000123", anchor="离线测试",
                   page_url=PAGE, monitor_page=USER, requested_quality="OD",
                   quality="unknown" if width == 360 else "OD")
    s.aix_profile_id, s.aix_web_id = PROFILE, WEB
    s.aix_video_index = s.aix_audio_index = None
    s.aix_candidate_count, s.aix_probe_count = 2, 1 if width == 360 else 2
    s.aix_partial = width == 360
    # The false-positive fixture advertises audio too. Only a probe on the
    # newly captured local fragment can detect the missing track.
    s.aix_measurement = Measurement(width, width*16//9, fps, kbps, None, None, True)
    s.quality_note = "AIXQ1:" + json.dumps(dict(
        width=width, height=width*16//9, fps=fps, bitrate_kbps=kbps, partial=s.aix_partial))
    return s


def run_case(root, ffmpeg, ffprobe, task_id, mode):
    from app import db
    from app.models import RecordTask
    from app.services import recorder, quality_guard
    directory = root / mode
    directory.mkdir()
    initial, candidate = CASES[mode]
    low, proposed = root / f"{initial.name}.mp4", root / f"{candidate.name}.mp4"
    switch = mode in ("upgrade", "fps_upgrade")
    with db.session_scope() as session:
        session.add(RecordTask(id=task_id, anchor="离线测试", url=USER, platform="douyin",
                               filename=str(directory), monitor_page=USER, status="connecting",
                               recording_mode="stream", format="mp4", segment=0,
                               naming_enabled=0, resolution="原画"))
    sup = recorder.Supervisor(task_id)
    sup.info = source(low, initial)
    sup.out_dir = directory
    attempts, children, watch = [], [], []
    real_spawn = subprocess.Popen
    real_consider = quality_guard.Guard._consider
    considered = threading.Event()
    observed = []
    real_measure = quality_guard.highest.measure_local

    def measure(probe, path, *args, **kwargs):
        result = real_measure(probe, path, *args, **kwargs)
        if result:
            observed.append((Path(path).name, result))
        return result

    def consider(guard):
        real_consider(guard)
        considered.set()

    def launch(cmd, *args, **kwargs):
        if os.path.normcase(str(cmd[0])) == os.path.normcase(str(ffmpeg)):
            path = Path(cmd[cmd.index("-i")+1])
            assert path in (low, proposed), path
            assert Path(cmd[-1]).resolve().is_relative_to(root.resolve()), cmd
            if mode == "fps_interrupted" and path == proposed:
                # Let this 1.5-second candidate reach EOF before the 3-second
                # proof period. Keep the primary on its ordinary infinite loop.
                cmd = list(cmd)
                cmd[cmd.index("-stream_loop") + 1] = "0"
            child = real_spawn(cmd, *args, **kwargs)
            children.append((path, child))
            return child
        return real_spawn(cmd, *args, **kwargs)

    def refresh(task, cancel):
        attempts.append(time.monotonic())
        return source(proposed, candidate)

    def watch_loop():
        try:
            watch.append(sup._watch())
        except BaseException as exc:
            watch.append(exc)

    with ExitStack() as stack:
        stack.enter_context(patch.object(quality_guard, "INITIAL_DELAY", 3.5))
        stack.enter_context(patch.object(quality_guard, "TRIAL_LIMIT", 10))
        stack.enter_context(patch.object(quality_guard, "_interval", return_value=60))
        stack.enter_context(patch.object(quality_guard, "_safe", side_effect=lambda uri: str(uri) in
                                         {str(low), str(proposed)}))
        stack.enter_context(patch.object(quality_guard, "_refresh", side_effect=refresh))
        stack.enter_context(patch.object(quality_guard.Guard, "_consider", consider))
        stack.enter_context(patch.object(quality_guard.highest, "measure_local", side_effect=measure))
        stack.enter_context(patch.object(recorder, "resolve", side_effect=AssertionError("network resolver")))
        stack.enter_context(patch.object(subprocess, "Popen", side_effect=launch))
        thread = threading.Thread(target=watch_loop, daemon=True)
        try:
            sup._spawn()
            original = sup.proc
            sup.drain_thread = threading.Thread(target=sup._drain, daemon=True)
            sup.drain_thread.start()
            thread.start()
            deadline = time.monotonic() + 32
            while time.monotonic() < deadline:
                assert not watch, (mode, watch)
                candidates = [p for path, p in children if path == proposed]
                marks = set(directory.glob("*.checking"))
                if marks:
                    visible = recorder.recording_files(directory)
                    if marks.intersection(directory.glob("*.checking")):
                        assert all(f.name == "seg_00001.mp4" for f in visible), (mode, visible)
                if switch:
                    if candidates and sup.proc is candidates[-1] and original.poll() is not None:
                        break
                else:
                    assert sup.proc is original and original.poll() is None, (mode, "original interrupted")
                    if mode == "fps_downgrade":
                        assert not candidates and not marks, (mode, "unexpected trial")
                        if considered.is_set():
                            break
                    if considered.is_set() and candidates and all(p.poll() is not None for p in candidates):
                        break
                time.sleep(0.1)
            else:
                raise AssertionError((mode, "no completed guard decision", len(attempts),
                                      [(p.name, c.poll()) for p, c in children]))
            assert attempts, "expected a background resolver call"
            assert considered.is_set() and any(name == "seg_00001.mp4" and m.has_audio
                                               for name, m in observed), (mode, observed)
            if mode == "fps_false":
                assert any(name == "seg_00002.mp4" and m.has_audio and abs(m.fps - 22) < 0.5
                           for name, m in observed), (mode, observed)
            active = sup.proc
            before = sup._newest_size()[1]
            for i in range(50):
                time.sleep(0.1)
                assert not watch and active is sup.proc and active.poll() is None, (mode, watch)
                if i >= 23 and sup._newest_size()[1] > before:
                    break
            assert sup._newest_size()[1] > before, (mode, "stalled after guard decision")
            assert sup.restarts == 0
            assert len(children) == (1 if mode == "fps_downgrade" else 2), (mode, children)
        finally:
            sup.stop_flag.set()
            if thread.is_alive():
                thread.join(12)
            sup._stop_proc()
            for _, child in children:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
        assert watch == ["stopped"], (mode, watch)
        assert not list(directory.glob("*.checking")), (mode, "orphaned candidate marker")
        expected = [initial, candidate] if switch else [initial]
        files = recorder.recording_files(directory)
        assert [p.name for p in files] == [f"seg_{n:05d}.mp4" for n in range(1, len(expected)+1)]
        assert sup._next_index() == len(expected)+1
    rates = [verify(ffmpeg, ffprobe, path, feed) for path, feed in zip(files, expected)]
    if mode == "fps_upgrade":
        assert rates[1] < rates[0], (mode, "expected a lower-bitrate 30fps stream", rates)
    print(mode, [p.name for p in files], [(s.width, s.fps, b) for s, b in zip(expected, rates)],
          "width/fps/kbps audio+decode OK",
          "primary PID changed:", original.pid != active.pid, flush=True)


def main(stage, ffmpeg, ffprobe):
    backend = stage / "vendor/rlive-func/backend"
    assert (backend / "app/services/quality_guard.py").is_file(), "expected a guard-enabled stage"
    sys.path.insert(0, str(backend))
    with tempfile.TemporaryDirectory(prefix="aix-guard-") as scratch:
        root = Path(scratch).resolve()
        env = dict(RLIVE_DATA=str(root / "data"), RLIVE_SAVE_DIR=str(root / "save"),
                   RLIVE_DB_URL="", RLIVE_FFMPEG=str(ffmpeg), RLIVE_FFPROBE=str(ffprobe),
                   RLIVE_FFMPEG_EXTRA="-re -stream_loop -1")
        with patch.dict(os.environ, env):
            from app import db
            from app.config import settings
            assert settings.data_dir == root / "data" and settings.save_dir == root / "save"
            assert Path(db.engine.url.database).resolve() == root / "data/rlive.db"
            settings.prepare()
            db.init_db()
            try:
                generate(ffmpeg, root / "low.mp4", 360, 15)
                generate(ffmpeg, root / "upgrade.mp4", 720, 30)
                generate(ffmpeg, root / "silent.mp4", 720, 30, audio=False)
                (root / "broken.mp4").write_bytes(b"invalid test media")
                generate(ffmpeg, root / "fps22.mp4", 720, 22, kbps=3200)
                generate(ffmpeg, root / "fps30.mp4", 720, 30, kbps=2560)
                generate(ffmpeg, root / "false30.mp4", 720, 22, kbps=2560)
                generate(ffmpeg, root / "silent30.mp4", 720, 30, audio=False, kbps=2560)
                generate(ffmpeg, root / "short30.mp4", 720, 30, kbps=2560, duration=1.5)
                for i, scenario in enumerate(CASES, start=1):
                    run_case(root, ffmpeg, ffprobe, i, scenario)
            finally:
                db.engine.dispose()


if __name__ == "__main__":
    main(*(Path(x).resolve(strict=True) for x in sys.argv[1:]))
