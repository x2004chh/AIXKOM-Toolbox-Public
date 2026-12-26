"""Supervise the chosen Douyin quality without tying room checks to the writer."""
from __future__ import annotations

import json
import shutil
import threading
import time

from ..adapters import highest, resolve
from ..adapters.base import StreamAccessRequired, StreamOffline, record_check_stop
from ..adapters.douyin_data import canonical_live_url, stable_monitor_page
from ..adapters.highest import _safe
from ..config import settings
from ..events import bus

INITIAL_DELAY = 15
TRIAL_LIMIT = 24
_checks = threading.BoundedSemaphore(2)
_log_lock = threading.Lock()


def _interval(current, partial, attempt):
    return highest.policy.interval(highest.policy.track(current), bool(partial), attempt)


def _same_broadcast(old, new):
    if not new or new.platform != "douyin" or not new.live:
        return False
    matches = set()
    for field in ("room_id", "author_id", "aix_web_id", "aix_profile_id", "live_started_at"):
        a, b = getattr(old, field, ""), getattr(new, field, "")
        if a and b:
            if str(a) != str(b):
                return False
            matches.add(field)
    return ("room_id" in matches or
            bool(matches & {"aix_web_id", "live_started_at"} and
                 matches & {"author_id", "aix_profile_id"}))


def eligible(task):
    return bool(task and task.recording_mode == "stream" and task.format in ("mp4", "ts")
                and not task.segment and not task.record_danmaku
                and highest._label(task.resolution) == "OD")


def _target(task):
    return stable_monitor_page(task.url) or stable_monitor_page(task.monitor_page or "") or task.url


def _refresh(task, cancel):
    token = record_check_stop.set(cancel)
    try:
        with highest.rechecking():
            return resolve(_target(task), json.loads(task.request_headers or "{}"),
                           resolution=task.resolution)
    finally:
        record_check_stop.reset(token)


def _verified_room(old, proposed):
    """Retry a verified desktop room when the broadcaster profile only yields preview."""
    url = canonical_live_url(getattr(old, "page_url", ""))
    web = getattr(old, "aix_web_id", "")
    if not url or not web or url.split("/")[-1] != web or not _same_broadcast(old, proposed):
        return ""
    dimensions = getattr(proposed, "aix_measurement", None)
    if (not dimensions or min(dimensions.width, dimensions.height) < 720
            or dimensions.fps_class() < 30 or getattr(proposed, "aix_room_partial", False)):
        return url
    return ""


def _metrics(m):
    return dict(width=m.width, height=m.height, fps=m.fps, bitrate_kbps=m.kbps) if m else {}


def _log(task_id, event, current=None, candidate=None, **counts):
    # Do not persist headers, URLs, account IDs or exceptions from the adapter.
    try:
        entry = dict(time=int(time.time()), task=task_id, event=event,
                     recorded=_metrics(current), proposed=_metrics(candidate), **counts)
        path = settings.data_dir / "logs" / "quality-guard.jsonl"
        with _log_lock:
            if path.exists() and path.stat().st_size >= 1024 * 1024:
                path.replace(path.with_suffix(".previous.jsonl"))
            with path.open("a", encoding="utf-8") as out:
                out.write(json.dumps(entry, separators=(",", ":")) + "\n")
    except Exception:
        pass


class Guard:
    """Only the supervisor thread owns child processes and changes the current file."""

    def __init__(self, owner):
        self.owner = owner
        m = getattr(getattr(owner, "info", None), "aix_measurement", None)
        urgent = not m or not m.has_audio or min(m.width, m.height) < 720
        self.next_check = time.monotonic() + (min(3, INITIAL_DELAY) if urgent else INITIAL_DELAY)
        self.worker = self.trial = self.result = None
        self.cancel = threading.Event()
        self.current = None
        self.attempt = 0
        self.lateral = False
        self.target = None

    def _observe(self, task, path):
        measurement, info, status = None, None, "checked"
        try:
            measurement = highest.measure_local(settings.ffprobe, path)
            if not self.cancel.is_set():
                info = _refresh(task, self.cancel)
                room = _verified_room(self.owner.info, info)
                if room and room != _target(task) and not self.cancel.is_set():
                    # Use the same browser session, never transplant a room URL
                    # into the stored monitor. Reject unmatched desktop results.
                    direct = task.model_copy(update={"url": room})
                    other = _refresh(direct, self.cancel)
                    old = getattr(info, "aix_measurement", None)
                    alt = getattr(other, "aix_measurement", None)
                    if (alt and _same_broadcast(self.owner.info, other)
                            and _same_broadcast(info, other) and (not old or alt.score() > old.score())):
                        info = other
        except StreamAccessRequired:
            status = "login_required"
        except StreamOffline:
            status = "offline"
        except Exception:
            status = "check_failed"
        finally:
            self.result = measurement, info, status
            _checks.release()

    def _schedule(self, partial):
        self.next_check = time.monotonic() + _interval(self.current, partial, self.attempt)
        self.attempt += 1

    def _update(self, partial):
        info = self.owner.info
        if self.current:
            note = "AIXQ1:" + json.dumps(dict(**_metrics(self.current), partial=bool(partial)),
                                         separators=(",", ":"))
            if info.quality_note != note:
                self.owner._patch(quality=info.quality, quality_note=note)
                info.quality_note = note

    def _consider(self):
        owner = self.owner
        measured, info, event = self.result
        self.worker = self.result = None
        self.current = measured or self.current
        match = _same_broadcast(owner.info, info)
        proposed = getattr(info, "aix_measurement", None) if match else None
        partial = not proposed or getattr(info, "aix_partial", True)
        if info and not match:
            event = "identity_unconfirmed"
        _log(owner.task_id, event, self.current, proposed,
             tested=getattr(info, "aix_probe_count", 0),
             candidates=getattr(info, "aix_candidate_count", 0), partial=partial)
        self._schedule(partial)
        if event == "login_required":
            # Never spin on a challenge. Keep the existing stream and login session.
            self.next_check = max(self.next_check, time.monotonic() + 45)
        self._update(partial)
        if (not measured or not highest.is_upgrade(measured, proposed) or
                not _safe(info.url) or info.kind not in ("flv", "hls")):
            return
        self.fps_trial = highest.faster_same_size(measured, proposed)
        # A prior bitrate-only handoff must not lock out a later real fps gain.
        if self.lateral and measured.has_audio and measured.width == proposed.width and not self.fps_trial:
            return
        if shutil.disk_usage(owner.out_dir).free < settings.min_free_bytes + (128 << 20):
            return
        # The old writer keeps running. Publish neither this file nor its PID
        # until real packets from the new writer establish an improvement.
        trial = self.trial = type(owner)(owner.task_id)
        trial.out_dir, trial.info = owner.out_dir, info
        self.deadline = time.monotonic() + TRIAL_LIMIT
        self.first_size = 0
        trial._spawn(trial=True)
        trial.drain_thread = threading.Thread(target=trial._drain, daemon=True)
        trial.drain_thread.start()
        _log(owner.task_id, "testing", measured, proposed)

    def _discard(self):
        trial, self.trial = self.trial, None
        if not trial:
            return
        trial._stop_proc(graceful_s=2)
        marker = getattr(trial, "_trial_marker", None)
        if marker and marker.is_file():
            # Only our unused transient test file can have a private marker.
            path = trial.current_output
            if path and path.is_file() and not path.is_symlink():
                path.unlink()
            marker.unlink()
        _log(self.owner.task_id, "retained_original", self.current)

    def _verify(self):
        trial, owner = self.trial, self.owner
        if time.monotonic() > self.deadline or trial.proc.poll() is not None:
            self._discard()
            return False
        path = trial.current_output
        if not path.is_file():
            return False
        size = path.stat().st_size
        if not self.first_size:
            self.first_size = size
            return False
        if size <= self.first_size or trial.output_seconds < 3:
            return False
        checked = highest.measure_local(settings.ffprobe, path)
        if not checked or not checked.has_audio:
            return False
        if (not highest.is_upgrade(self.current, checked)
                or (self.fps_trial and not highest.faster_same_size(self.current, checked))):
            self._discard()
            return False
        if owner.stop_flag.is_set() or trial.proc.poll() is not None or owner.proc.poll() is not None:
            self._discard()
            return False
        # The marker is the publication boundary, including after crash recovery.
        trial._trial_marker.unlink()
        self.trial = None
        old = self.current
        self.lateral = old.width == checked.width
        try:
            owner._stop_proc(graceful_s=3)
        finally:
            owner.proc, owner.info = trial.proc, trial.info
            owner.current_output, owner.drain_thread = path, trial.drain_thread
            owner.has_media, owner.output_seconds = True, trial.output_seconds
            trial._forward_to = owner
        self.current, self.attempt = checked, 0
        partial = getattr(owner.info, "aix_partial", True)
        self._schedule(partial)
        _log(owner.task_id, "upgraded", old, checked)
        owner.info.quality_note = ""
        self._update(partial)
        bus.emit("record.spawned", {"id": owner.task_id, "pid": owner.proc.pid,
                                    "restart": owner.restarts})
        return True

    def tick(self, task):
        owner = self.owner
        try:
            if (owner.stop_flag.is_set() or not owner.has_media or owner.sidecars or
                    owner.info.platform != "douyin" or not eligible(task)):
                if self.worker:
                    self.cancel.set()
                    self.worker = None
                self._discard()
                return False
            target = _target(task)
            if self.target is None:
                self.target = target
            if self.target != target:
                self.close()
                return False
            if self.trial:
                return self._verify()
            if self.worker:
                if not self.worker.is_alive():
                    self._consider()
            elif time.monotonic() >= self.next_check and not self.cancel.is_set():
                if not _checks.acquire(blocking=False):
                    self.next_check = time.monotonic() + 3
                    return False
                try:
                    self.worker = threading.Thread(target=self._observe, daemon=True,
                        args=(task, owner.current_output), name=f"quality-{owner.task_id}")
                    self.worker.start()
                except Exception:
                    self.worker = None
                    _checks.release()
                    raise
        except Exception:
            self._schedule(True)
            _log(owner.task_id, "guard_error", self.current)
            try:
                self._discard()
            except Exception:
                pass
        return False

    def close(self):
        self.cancel.set()
        try:
            self._discard()
        except Exception:
            _log(self.owner.task_id, "cleanup_failed")
