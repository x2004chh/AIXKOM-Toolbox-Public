"""Compare only streams offered by this Douyin room. Never persist signed URLs."""
from __future__ import annotations

from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass, field, replace
import json
import math
import os
import re
import subprocess
import threading
import time
from urllib.parse import urlsplit

from .base import check_recording_cancelled


_RANK = {"4K": 7, "OD": 6, "UHD": 5, "HD": 4, "SD": 3, "LD": 2, "player": 1}
_TOTAL = 3.2
_PER_URL = 1.45
_TOP_URL = 2.75
_LIMIT = 4
_SLOTS = threading.BoundedSemaphore(_LIMIT)  # shared across simultaneous rooms
_RECHECK = ContextVar("douyin_quality_recheck", default=False)
_RECHECK_TOTAL = 10.0
_RECHECK_TOP = 5.5
_RECHECK_OTHER = 3.2
# Background checks must not take the last slot from a newly live room.
_BACKGROUND = threading.BoundedSemaphore(_LIMIT - 1)


@contextmanager
def rechecking():
    """Extend probe time only while an existing capture is still running."""
    token = _RECHECK.set(True)
    try:
        yield
    finally:
        _RECHECK.reset(token)


def is_rechecking():
    return _RECHECK.get()


@dataclass(frozen=True)
class Candidate:
    url: str = field(repr=False)
    kind: str
    quality: str
    backup: bool = False


def _label(name):
    key = str(name).strip().upper()
    if "4K" in key or "2160" in key:
        return "4K"
    if key in ("ORIGIN", "ORIGINAL", "蓝光", "BD", "原画") or key.startswith((
            "ORIGIN_", "ORIGINAL_", "蓝光", "原画")):
        return "OD"
    if key.startswith(("UHD_", "FULL_HD", "FHD", "1080")):
        return "UHD"
    return {"FULL_HD1": "UHD", "HD1": "HD", "SD1": "SD", "SD2": "LD",
            "超清": "UHD", "高清": "HD", "标清": "SD", "流畅": "LD"}.get(
                key, key if key in _RANK else "unknown")


def _safe(url):
    # Same CDN boundary as douyin_cdp._capture. No userinfo, nonstandard ports,
    # bare IPs, alternate protocols or ambiguous authority/path delimiters.
    if not isinstance(url, str) or len(url) > 8192 or re.search(r"[\x00-\x20\x7f\\#]", url):
        return False
    try:
        parsed = urlsplit(url)
        host = parsed.hostname or ""
        return (parsed.scheme in ("https", "http") and parsed.username is None
                and parsed.port in (None, 443 if parsed.scheme == "https" else 80)
                and re.fullmatch(r"(?:[a-z0-9-]+\.)*(?:douyincdn|douyinliving)\.com", host)
                is not None and parsed.path.startswith("/"))
    except ValueError:
        return False


def _obj(value):
    if isinstance(value, str) and value.lstrip().startswith("{"):
        try:
            value = json.loads(value)
        except (ValueError, RecursionError):
            return {}
    return value if isinstance(value, dict) else {}


def collect(room):
    """Read the caller's verified room only. Do not crawl other rooms or invent URLs."""
    found = {}

    def add(value, kind, label, backup=False, depth=0):
        if depth > 4:
            return
        if isinstance(value, list):
            for i, url in enumerate(value):
                add(url, kind, label, backup or i > 0, depth + 1)
        elif isinstance(value, dict):
            for key in ("url", "url_list", "urlList", "backup", "backup_url", "backupUrl"):
                if key in value:
                    add(value[key], kind, label, backup or key.startswith("backup"), depth + 1)
        elif _safe(value):
            option = Candidate(value, kind, _label(label), backup)
            prior = found.get(value)
            if prior is None or (_RANK.get(option.quality, 0), not backup) > (
                    _RANK.get(prior.quality, 0), not prior.backup):
                found[value] = option

    room = _obj(room)
    source = _obj(room.get("stream_url") or room.get("streamUrl"))
    for key, kind in (("flv_pull_url", "flv"), ("flvPullUrl", "flv"),
                      ("flv_pull_url_map", "flv"), ("flvPullUrlMap", "flv"),
                      ("hls_pull_url_map", "hls"), ("hlsPullUrlMap", "hls"),
                      ("hls_pull_url", "hls"), ("hlsPullUrl", "hls")):
        value = source.get(key)
        if _obj(value):
            for label, url in _obj(value).items():
                add(url, kind, label)
        else:
            add(value, kind, "unknown")

    sdk = _obj(source.get("live_core_sdk_data") or source.get("liveCoreSdkData"))
    pull = _obj(sdk.get("pull_data") or sdk.get("pullData"))
    streams = _obj(pull.get("stream_data") or pull.get("streamData"))
    for label, data in _obj(streams.get("data")).items():
        for line, value in _obj(data).items():
            if not re.fullmatch(r"(?:main|backup|back|backup_list|backupList)\d*", line):
                continue
            for item in value if isinstance(value, list) else [value]:
                for key, link in _obj(item).items():
                    match = re.fullmatch(r"(flv|hls)(?:_backup|_url|Backup|Url)?", key)
                    if match:
                        add(link, match[1], label, line != "main" or "backup" in key.lower())
    return list(found.values())


def _int(value, high, minimum=1):
    if isinstance(value, bool) or not str(value).isdigit():
        return None
    number = int(value)
    return number if minimum <= number <= high else None


def _fps(value):
    try:
        a, _, b = str(value).partition("/")
        rate = float(a) / float(b or 1)
        if math.isfinite(rate) and 0 < rate <= 1000:
            return round(rate, 3)
    except (ValueError, ZeroDivisionError, OverflowError):
        pass
    return None


@dataclass(frozen=True)
class Measurement:
    width: int
    height: int
    fps: float | None
    kbps: int | None
    video: int | None
    audio: int | None
    has_audio: bool

    def fps_class(self):
        # Treat 29.97/30 (and 59.94/60) as one cadence. Some FLVs advertise
        # a millisecond time base as r_frame_rate when the average is unknown.
        return int(self.fps + .5) if self.fps and 0 < self.fps <= 240 else 0

    def score(self):
        # When several tracks are available, keep a usable soundtrack for ASR.
        # A sole video-only stream still records, even when its audio is missing.
        return self.has_audio, self.width * self.height, self.fps_class(), self.kbps or 0


def _measure(raw, master):
    if len(raw) > 256 * 1024:
        return None
    doc = json.loads(raw)
    tracks = {_int(s.get("index"), 65535, 0): s for s in doc.get("streams", [])}
    tracks.pop(None, None)
    videos = [i for i, s in tracks.items() if s.get("codec_type") == "video"]
    multi = master and len(videos) > 1
    options = []
    for index in videos if multi else videos[:1]:
        video = tracks[index]
        w, h = (_int(video.get(k), 16384) for k in ("width", "height"))
        if not w or not h:
            continue
        fps = _fps(video.get("avg_frame_rate")) or _fps(video.get("r_frame_rate"))
        bps = (_int(video.get("bit_rate"), 10**10)
               or _int(video.get("tags", {}).get("variant_bitrate"), 10**10))
        audio = None
        for program in doc.get("programs", []):
            group = [t.get("index") for t in program.get("streams", [])]
            if index not in group:
                continue
            bps = bps or _int(program.get("tags", {}).get("variant_bitrate"), 10**10)
            audio = next((i for i in group if tracks.get(i, {}).get("codec_type") == "audio"), None)
            if audio is not None:
                break
        if len(videos) == 1:
            bps = bps or _int(doc.get("format", {}).get("bit_rate"), 10**10)
        has_audio = audio is not None or ((not multi or not doc.get("programs")) and
                    any(s.get("codec_type") == "audio" for s in tracks.values()))
        kbps = round(bps / 1000) if bps and 1000 <= bps <= 10**9 else None
        options.append(Measurement(w, h, fps, kbps,
                                   index if multi else None, audio if multi else None, has_audio))
    return max(options, key=Measurement.score, default=None)


def _start(ffprobe, item):
    # Only the verified executable and the public CDN URL are used. No inherited
    # proxies, room headers, cookies, credential-bearing referrers or local files.
    background = is_rechecking()
    return subprocess.Popen([
        str(ffprobe), "-v", "error", "-protocol_whitelist", "https,http,tls,tcp",
        "-format_whitelist", "flv,hls,mpegts,mov,aac", "-max_redirects", "0",
        "-rw_timeout", "5200000" if background else "2400000",
        "-analyzeduration", "2000000" if background else "1000000",
        "-probesize", "2097152" if background else "524288",
        "-max_streams", "64", "-referer", "https://live.douyin.com/",
        "-show_entries", "stream=index,codec_type,width,height,avg_frame_rate,r_frame_rate,bit_rate:"
        "stream_tags=variant_bitrate:program=program_id:program_tags=variant_bitrate:"
        "program_stream=index,codec_type:format=bit_rate", "-of", "json", item.url,
    ], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        # Winsock cannot load its providers with a completely empty
        # environment on Windows (WSAEPROVIDERFAILEDINIT, 10106).
        env={k: os.environ[k] for k in ("SystemRoot",) if k in os.environ},
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))


def _stop(proc):
    try:
        if proc.poll() is None:
            proc.kill()
            proc.communicate(timeout=0.1)
    except (OSError, subprocess.SubprocessError):
        pass


def _acquire(background):
    if background and not _BACKGROUND.acquire(blocking=False):
        return False
    if _SLOTS.acquire(blocking=False):
        return True
    if background:
        _BACKGROUND.release()
    return False


def _release(background, proc=None):
    try:
        if proc is not None:
            _stop(proc)
    finally:
        _SLOTS.release()
        if background:
            _BACKGROUND.release()


def _probes(items, ffprobe, automatic):
    # Poll on the resolver's thread to retain the supervisor's cancellation context.
    active, results = {}, {}
    pending = iter(items)
    more = True
    background = automatic and is_rechecking()
    deadline = time.monotonic() + (_RECHECK_TOTAL if background else _TOTAL)
    try:
        while (more or active) and time.monotonic() < deadline:
            check_recording_cancelled()
            while (more and len(active) < _LIMIT and time.monotonic() < deadline
                   and _acquire(background)):
                item = next(pending, None)
                if item is None:
                    _release(background)
                    more = False
                    break
                try:
                    proc = _start(ffprobe, item)
                except (OSError, ValueError, subprocess.SubprocessError):
                    _release(background)
                    check_recording_cancelled()
                    continue
                # Some top-tier playlists need a second manifest or a keyframe.
                # Keep their probe alive, without extending the room deadline.
                priority = automatic and _RANK.get(_label(item.quality), 0) >= _RANK["UHD"]
                if background:
                    budget = _RECHECK_TOP if priority else _RECHECK_OTHER
                else:
                    budget = _TOP_URL if priority else _PER_URL
                active[proc] = (item, min(deadline, time.monotonic() + budget))
            if more and not active:
                time.sleep(0.02)
            for proc, (item, end) in list(active.items()):
                try:
                    data, _ = proc.communicate(timeout=0.015)
                    if proc.returncode == 0:
                        measured = _measure(data, automatic and item.kind == "hls")
                        if measured:
                            results[item.url] = measured
                except subprocess.TimeoutExpired:
                    if time.monotonic() < end:
                        continue
                except (OSError, subprocess.SubprocessError, ValueError, TypeError, AttributeError, RecursionError):
                    pass
                del active[proc]
                _release(background, proc)
    finally:
        for proc in active:
            _release(background, proc)
    return results


def _rank(item):
    return _RANK.get(_label(item.quality), 0)


def _ordered(options, original):
    # Test one of each top tier/protocol before its CDN mirrors. Primary low
    # tiers must not crowd out an original-quality backup in a short check.
    ranked = sorted(options, key=lambda c: (-_rank(c), c.backup, c.url != original.url))
    first, mirrors, seen = [], [], set()
    for c in ranked:
        key = (_rank(c), c.kind)
        (mirrors if key in seen else first).append(c)
        seen.add(key)
    top = _RANK["UHD"]
    return ([c for c in first if _rank(c) >= top]
            + [c for c in mirrors if _rank(c) >= top]
            + [c for c in first if _rank(c) < top]
            + [c for c in mirrors if _rank(c) < top])


def choose(info, candidates, ffprobe):
    """Update an existing StreamInfo. A failed measurement never prevents recording."""
    check_recording_cancelled()
    original = Candidate(info.url, info.kind, info.quality)
    automatic = _label(info.requested_quality) == "OD"
    options = {}
    if automatic:
        for c in candidates:
            if c.kind not in ("flv", "hls") or not _safe(c.url):
                continue
            prior = options.get(c.url)
            if prior is None or (_rank(c), not c.backup) > (_rank(prior), not prior.backup):
                options[c.url] = c
    if _safe(info.url):
        if info.url not in options or _rank(original) > _rank(options[info.url]):
            options[info.url] = original
    items = _ordered(options.values(), original)
    results = _probes(items, ffprobe, automatic) if items and ffprobe else {}
    check_recording_cancelled()
    best = max((c for c in items if c.url in results), key=lambda c: (
        *results[c.url].score(), _rank(c),
        not c.backup, c.url == original.url), default=original)
    measured = results.get(best.url)
    if measured and best != original:
        info.url, info.kind, info.quality = best.url, best.kind, best.quality
        info.ext = "ts" if best.kind == "hls" else "flv"
    info.aix_video_index = measured.video if measured and automatic else None
    info.aix_audio_index = measured.audio if measured and automatic else None
    info.aix_measurement = measured
    info.aix_probe_count = len(results)
    info.aix_candidate_count = len(items)
    info.aix_partial = bool(not measured or len(results) != len(items)
                            or original.quality == "player" or getattr(info, "aix_room_partial", False))
    info.quality_note = "AIXQ1:" + json.dumps({
        "width": measured.width if measured else None,
        "height": measured.height if measured else None,
        "fps": measured.fps if measured else None,
        "bitrate_kbps": measured.kbps if measured else None,
        "partial": info.aix_partial,
    }, separators=(",", ":"))
    return info


def _observed(info):
    if isinstance(info, Measurement):
        return info
    if _label(getattr(info, "requested_quality", None)) != "OD":
        return None
    return getattr(info, "aix_measurement", None)


def faster_same_size(old, new):
    """Prefer a real cadence change, never small probe/clock differences."""
    if (old.width, old.height) != (new.width, new.height):
        return False
    before, after = old.fps_class(), new.fps_class()
    if not before or after - before < max(5, before * .20):
        return False
    # 30 fps can cost less than a 22 fps rendition on another codec or CDN.
    # Keep the old protection against severe compression at high frame rates.
    return after <= 30 or not (old.kbps and new.kbps and new.kbps < old.kbps * .85)


def is_upgrade(current, candidate):
    """Compare measurements after the caller has verified the broadcast identity.

    Run this again on the two local recordings before committing a handoff.
    Metadata labels and signed URL changes are never a reason to switch.
    """
    old, new = _observed(current), _observed(candidate)
    if not isinstance(old, Measurement) or not isinstance(new, Measurement) or not new.has_audio:
        return False
    if min(old.width, old.height, new.width, new.height) <= 0:
        return False
    if new.width < old.width or new.height < old.height:
        return False
    if old.fps and new.fps and new.fps < old.fps * 0.8:
        return False
    if new.width * new.height >= old.width * old.height * 1.15:
        return True
    if (new.width, new.height) != (old.width, old.height):
        return False
    if not old.has_audio:
        return True
    if not old.fps_class() or not new.fps_class():
        return False
    if faster_same_size(old, new):
        return True
    # Only compare bitrates inside the same cadence class.
    return bool(new.fps_class() == old.fps_class() and old.kbps and new.kbps
                and new.kbps >= max(old.kbps + 700, old.kbps * 1.7))


def _local_packets(raw):
    if len(raw) > 256 * 1024:
        return None
    doc = json.loads(raw)
    tracks = doc.get("streams", [])
    # A fragmented MP4 may contain a perfectly valid header and no audio or
    # video data yet. Only count actual packets in the recorded file.
    available = [s for s in tracks if _int(s.get("nb_read_packets"), 512, 3)]
    measured = _measure(json.dumps({"streams": available}), False)
    if not measured or "packets" not in doc:
        return measured
    # Validate the actual local file, including streams whose container declares
    # 30 fps but only delivers 22. Sort presentation times for reordered frames.
    index = next(t["index"] for t in available if t.get("codec_type") == "video")
    times = sorted({float(p["pts_time"]) for p in doc["packets"]
                    if p.get("stream_index") == index and p.get("pts_time") not in (None, "N/A")})
    if len(times) < 12 or not all(map(math.isfinite, times)):
        return None
    # A sample may end between a B-frame and its future reference picture.
    trimmed = times[3:-3]
    span = trimmed[-1] - trimmed[0]
    if span < 1.0:
        return None
    rate = _fps((len(trimmed) - 1) / span)
    return replace(measured, fps=rate) if rate else None


def measure_local(ffprobe, path):
    """Check a short, bounded packet sample from a recorder-owned MP4 or TS."""
    check_recording_cancelled()
    if not ffprobe or not path:
        return None
    try:
        filename = os.path.abspath(os.fspath(path))
        if (filename.startswith(("\\\\", "//")) or ":" in os.path.splitdrive(filename)[1]
                or not filename.lower().endswith((".mp4", ".ts")) or not os.path.isfile(filename)):
            return None
        proc = subprocess.Popen([
            str(ffprobe), "-v", "error", "-protocol_whitelist", "file",
            "-format_whitelist", "mov,mpegts", "-max_streams", "8",
            "-probesize", "2097152", "-analyzeduration", "2000000",
            "-read_intervals", "%+#512", "-count_packets", "-show_entries",
            "packet=stream_index,pts_time:stream=index,codec_type,width,height,avg_frame_rate,r_frame_rate,bit_rate,nb_read_packets",
            "-of", "json=compact=1", filename,
        ], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            env={k: os.environ[k] for k in ("SystemRoot",) if k in os.environ},
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    except (OSError, TypeError, ValueError, subprocess.SubprocessError):
        return None
    deadline = time.monotonic() + 3.0
    try:
        while time.monotonic() < deadline:
            check_recording_cancelled()
            try:
                data, _ = proc.communicate(timeout=0.1)
                return _local_packets(data) if proc.returncode == 0 else None
            except subprocess.TimeoutExpired:
                continue
            except (OSError, ValueError, TypeError, AttributeError, RecursionError, subprocess.SubprocessError):
                return None
        return None
    finally:
        _stop(proc)
