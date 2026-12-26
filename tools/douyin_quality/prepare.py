"""Build a private copy of the matching local recorder sources. The studio stays untouched."""
import argparse
import hashlib
import runpy
import shutil
from pathlib import Path


def replace_once(path, text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"{path.name} has changed, check the adapter before rebuilding")
    return text.replace(old, new)


def build(src, stage):
    src, stage = src.resolve(strict=True), stage.resolve()
    if stage.is_relative_to(src) or src.is_relative_to(stage) or stage.exists():
        raise ValueError("use a new isolated build directory")
    local = Path(__file__).parent
    rec = Path('vendor/rlive-func/backend')
    module = stage/rec/'app'
    files = sorted([Path('native/Aix.Recorder.spec'), rec/'studio_runner.py',
                    *[p.relative_to(src) for p in (src/rec/'app').rglob('*.py')]])
    stage.mkdir(parents=True)
    lines = []
    for file in files:
        origin = src/file
        if not origin.resolve(strict=True).is_relative_to(src):
            raise ValueError("unexpected external link")
        target = stage/file
        target.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(origin, target)
        lines.append(hashlib.sha256(target.read_bytes()).hexdigest()+'  '+file.as_posix())
    (stage/'upstream.sha256').write_text('\n'.join(lines)+'\n', encoding='utf-8')
    spec = stage/'native/Aix.Recorder.spec'
    spec.write_text(replace_once(spec, spec.read_text("utf8"), "binaries = []",
        'import os\nbinaries = [(os.path.join(SPECPATH, "aixkom_record_policy.dll"), ".")]'), encoding="utf8")
    shutil.copyfile(local/'policy.py', module/'adapters/policy.py')
    shutil.copyfile(local/'highest.py', module/'adapters/highest.py')
    shutil.copyfile(local/'login_check.py', module/'adapters/login_check.py')
    runner = module.parent/'studio_runner.py'
    login = '@app.get("/api/studio/login/state")'
    content = replace_once(runner, runner.read_text(encoding='utf-8'), login, '''@app.post("/api/studio/login/verify")
def verify_saved_login():
    from app.adapters.login_check import verify
    return ok(verify())

''' + login)
    compile(content, str(runner), 'exec')
    runner.write_text(content, encoding='utf-8')
    f = module/'adapters/douyin_data.py'
    data = f.read_text(encoding='utf-8')
    data = replace_once(f, data, '    source = as_object(room.get("stream_url") or room.get("streamUrl"))', '''
    from .highest import collect
    candidates = collect(room)
    source = as_object(room.get("stream_url") or room.get("streamUrl"))''')
    for protocol, key1, key2 in (('flv','flv_pull_url','flvPullUrl'), ('hls','hls_pull_url_map','hlsPullUrlMap')):
        data = replace_once(f, data, f'{protocol} = dict(source.get("{key1}") or source.get("{key2}") or {{}})',
                            f'{protocol} = dict(as_object(source.get("{key1}") or source.get("{key2}")))')
    data = replace_once(f, data, 'main = as_object(streams).get("main") or {}',
                        'main = as_object(as_object(streams).get("main"))')
    data = replace_once(f, data, '    requested = normalize_quality(resolution)', '''
    requested = normalize_quality(resolution)
    # Keep old explicit HD/SD preferences. If only SDK backup/single HLS fields
    # exist, still give the recorder an initial playable address.
    if not any(isinstance(u, str) and u.startswith(("http://","https://"))
               for u in list(flv.values()) + list(hls.values())):
        for option in candidates:
            (flv if option.kind == "flv" else hls).setdefault(option.quality, option.url)''')
    data = replace_once(f, data, 'return StreamInfo(url=media,', 'info = StreamInfo(url=media,')
    data = replace_once(f, data, 'requested_quality=requested, quality_note=note)',
                        'requested_quality=requested, quality_note=note)\n        info.aix_candidates = candidates\n        return info')
    # The recorder is an isolated copy. Refuse to splice a different upstream.
    if hashlib.sha256(f.read_bytes()).hexdigest() != "4959721474c00addd7c6e8d9dbde5bf26052656485ca10516b277359de8f7967":
        raise ValueError("Recheck primary room fields in the updated douyin_data.py")
    data = data[:data.index("def rooms_in(")] + data[data.index("def live_start_metadata("):]
    data = replace_once(f, data, "    # A public room address survives the end of a broadcast.", '''
    uid = str(user.get("uid") or user.get("id_str") or "")
    owner_uid = str(owner.get("uid") or owner.get("id_str") or owner.get("id") or "")
    if uid and owner_uid and uid != owner_uid:
        return ""
    # A public room address survives the end of a broadcast.''')
    f.write_text(data, encoding='utf-8')

    shutil.copyfile(local/'room_match.py', module/'adapters/room_match.py')
    f = module/'adapters/douyin_cdp.py'
    if hashlib.sha256(f.read_bytes()).hexdigest() != "c73946511b4ba85265d0f398fdb26905638d2fac0067312a86dbdfa0a84001a3":
        raise ValueError("Recheck room navigation in the updated douyin_cdp.py")
    data = f.read_text(encoding='utf-8')
    data = replace_once(f, data, 'MEDIA_HINTS = (".flv", ".m3u8")\n', '')
    data = replace_once(f, data, 'broadcaster_metadata, rooms_in, room_stream, stable_monitor_page',
                        'broadcaster_metadata, as_object, room_stream, stable_monitor_page\nfrom .room_match import RoomTarget')
    data = data[:data.index('    expected_profile = profile_id(page_url)')] + '''    match = RoomTarget(page_url)
    expected_profile = match.profile
    best: StreamInfo | None = None
    profile_fallback = None
    follow_until = 0.0
''' + data[data.index('    pending_bodies = {}'):]
    data = data[:data.index('        def read_room(')] + '''        def read_room(payload, response_url):
            nonlocal best, current_url, expected_profile, profile_fallback, follow_until
            if best is not None or not isinstance(payload, dict):
                return
            match.observe(current_url)
            expected_profile = match.profile
            if expected_profile and not canonical_live_url(current_url):
                verified_user = profile_metadata(payload, expected_profile)
                if verified_user:
                    identity.update({key: value for key, value in verified_user.items() if value})
                    identity["monitor_page"] = stable_monitor_page(current_url, expected_profile)
                user = as_object(payload.get("user") or as_object(payload.get("data")).get("user"))
                embedded = profile_room(payload, expected_profile)
                target = profile_live_url(payload, expected_profile)
                if embedded or target:
                    if not match.bind_profile(target, user, embedded[0] if embedded else None):
                        return
                    if embedded:
                        room, owner = embedded
                        try:
                            preview = room_stream(room, owner, target or current_url, effective, resolution)
                            if requested != "OD" or not target:
                                best = preview
                                return
                            if profile_fallback is None:
                                profile_fallback = preview
                                follow_until = time.monotonic() + 3.5
                        except ValueError:
                            pass
                    if target and canonical_live_url(current_url) != target:
                        current_url = target
                        send("Page.navigate", {"url": target})
                    return
            selected = match.select(payload, current_url, response_url)
            if selected is None:
                return
            room, owner = selected
            identity.update({key: value for key, value in broadcaster_metadata(
                owner, room.get("anchor_name") or "").items() if value})
            try:
                best = room_stream(room, owner, canonical_live_url(current_url) or current_url,
                                   effective, resolution)
            except ValueError:
                pass

''' + data[data.index('        def consider('):]
    data = replace_once(f, data, '        while time.monotonic() < deadline and best is None:',
                        '''        while time.monotonic() < deadline and best is None:
            if profile_fallback and time.monotonic() >= follow_until:
                break''')
    data = replace_once(f, data, '''            if candidate and time.monotonic() - candidate_at >= 2.5:
                break
''', '')
    data = replace_once(f, data, '                    current_url = snapshot.get("url") or current_url',
                        '''                    current_url = snapshot.get("url") or current_url
                    match.observe(current_url)''')
    data = replace_once(f, data, '                    if desktop_page and desktop_page not in converted_profiles:',
                        '                    if desktop_page and profile_id(current_url) == match.profile and desktop_page not in converted_profiles:')
    data = replace_once(f, data, '                        candidate, candidate_at = None, 0\n', '')
    # A share may redirect through the scene URL without a committed document.
    data = replace_once(f, data, '                    current_url = frame.get("url") or current_url',
                        '''                    current_url = frame.get("url") or current_url
                    match.observe(current_url)''')
    data = data[:data.index('                requests[params.get("requestId")]')] + '''                if params.get("type") == "Document" and match.share:
                    match.observe((params.get("redirectResponse") or {}).get("url") or "", redirect=True)
                    match.observe((params.get("request") or {}).get("url") or "", redirect=True)
''' + data[data.index('            elif method == "Network.responseReceived":'):]
    # CDN traffic can be a preloaded recommendation. Only URLs belonging to
    # the verified main room/preview can be recorded or compared for quality.
    data = data[:data.index('                parsed = urlparse(u)')] + data[data.index('            elif method == "Network.loadingFinished"'):]
    data = data[:data.index('        if best is None and candidate:')] + '''        if profile_fallback is not None:
            if best is None:
                best = profile_fallback
            elif (best.room_id and best.room_id == profile_fallback.room_id
                    and best.page_url == profile_fallback.page_url):
                best.aix_candidates.extend(profile_fallback.aix_candidates)
''' + data[data.index('        if best is None:\n            if expected_profile'):]
    data = replace_once(f, data, '已打开直播间，但未取得可用直播流；未获得明确的未开播或登录验证信息',
                        '暂时无法确认目标直播间的画面，已跳过推荐直播，等待下次检查')
    anchor = '        cookie_id = send("Network.getCookies", {"urls": [best.url]})'
    data = replace_once(f, data, anchor, '''
        # Choose only among the verified room's variants. Obtain the usual
        # media-domain cookies for the final URL, never the candidate URLs.
        from ..config import settings
        from .highest import choose
        best.headers.setdefault("Referer", best.page_url or "https://live.douyin.com/")
        choose(best, getattr(best, "aix_candidates", ()), settings.ffprobe)
        best.__dict__.pop("aix_candidates", None)
''' + anchor)
    f.write_text(data, encoding='utf-8')
    f = module/'services/recorder.py'
    data = f.read_text(encoding='utf-8')
    # A stable configured profile/room outranks any stale pre-fix cache.
    data = replace_once(f, data, '        target = task.url if self.retry_original_page or not cached else cached',
                        '''        configured = stable_monitor_page(task.url) if douyin else ""
        target = configured or (task.url if self.retry_original_page or not cached else cached)''')
    data = replace_once(f, data, 'cmd += ["-map", "0:v:0?", "-map", "0:a:0?", "-c", "copy"]',
                        '''vi = getattr(self.info, "aix_video_index", None)
            ai = getattr(self.info, "aix_audio_index", None)
            cmd += ["-map", f"0:{vi}" if vi is not None else "0:v:0?",
                    "-map", f"0:{ai}" if ai is not None else "0:a:0?", "-c", "copy"]''')
    f.write_text(data, encoding='utf-8')
    for patch in ('enhance_room.py', 'install_guard.py', 'sync_profile.py'):
        runpy.run_path(str(local / patch))['install'](module)
    recorder = module/'services/recorder.py'
    code = recorder.read_text('utf-8')
    for old, new in [
        ('from ..adapters import resolve\n','from ..adapters import resolve, policy\n'),
        ('if time.time() - last_change > limit:', 'if policy.stalled(time.monotonic() - last_change, seen_growth, settings.startup_timeout, settings.stall_seconds):'),
        ('if self.fast_failures >= settings.max_fast_failures:', 'delay = policy.backoff(self.restarts, settings.backoff_max, self.fast_failures, settings.max_fast_failures)\n                if delay < 0:'),
        ('wait = min(settings.backoff_max, 2 ** min(self.restarts, 6))', 'wait = delay'),
        ('if task and task.segment > 0 and time.time() - spawned > settings.rotate_hours * 3600:', 'free = shutil.disk_usage(self.out_dir).free if self.out_dir else 1 << 40\n            action = policy.boundary(free, settings.min_free_bytes, time.monotonic()-spawned, settings.rotate_hours*3600, bool(task and task.segment > 0))\n            if action == 1:'),
        ('free = shutil.disk_usage(self.out_dir).free if self.out_dir else 1 << 40\n            if free < settings.min_free_bytes:', 'if action == 2:'),
    ]:
        code = replace_once(recorder, code, old, new)
    i, j = code.index('    def _watch_quality('), code.index('    def _stop_proc(')
    code = code[:i]+code[i:j].replace('time.time()', 'time.monotonic()')+code[j:]
    recorder.write_text(code, encoding='utf-8')
    # A restarted supervisor must wait for the previous adapter to finish closing.
    runner = stage/rec/'studio_runner.py'
    code = runner.read_text("utf-8")
    runner.write_text(replace_once(runner,code,'server: uvicorn.Server | None = None',
        'import msvcrt\nsettings.prepare()\n_writer = open(settings.data_dir / "record-owner.lock", "a+b")\n_writer.seek(0)\nmsvcrt.locking(_writer.fileno(), msvcrt.LK_NBLCK, 1)\nserver: uvicorn.Server | None = None'),encoding='utf-8')
    for path in module.rglob('*.py'):
        compile(path.read_text(encoding='utf-8-sig'), str(path), 'exec')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument("src", type=Path)
    parser.add_argument("stage", type=Path)
    args = parser.parse_args()
    build(args.src, args.stage)
