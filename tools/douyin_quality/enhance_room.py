"""Build the room collection window into the private recorder copy."""
from pathlib import Path
import shutil


def rewrite(text):
    def once(before, after):
        nonlocal text
        if text.count(before) != 1:
            raise ValueError("Recheck the staged room capture adapter: " + before[:65])
        text = text.replace(before, after, 1)

    once("from .room_match import RoomTarget",
         "from .room_match import RoomTarget\nfrom .room_window import RoomWindow")
    once("""    best: StreamInfo | None = None
    profile_fallback = None
    follow_until = 0.0""", """    window = RoomWindow(match, requested)""")
    once("""            nonlocal best, current_url, expected_profile, profile_fallback, follow_until
            if best is not None or not isinstance(payload, dict):""",
         """            nonlocal current_url, expected_profile
            if not isinstance(payload, dict) or (not window.automatic and window.main):""")
    once("""            if expected_profile and not canonical_live_url(current_url):""",
         """            if expected_profile and profile_id(current_url) == expected_profile:
                if response_url and urlparse(response_url).hostname not in {
                    "www.douyin.com", "douyin.com", "www.iesdouyin.com", "v.douyin.com"
                }:
                    return""")
    once("""                            if requested != "OD" or not target:
                                best = preview
                                return
                            if profile_fallback is None:
                                profile_fallback = preview
                                follow_until = time.monotonic() + 3.5""",
         """                            window.offer(preview, room, owner, time.monotonic(), preview=True)
                            if not window.automatic:
                                return""")
    once("""            room, owner = selected
            identity.update""", """            room, owner = selected
            if not window.accepts(room, owner):
                return
            identity.update""")
    once("""                best = room_stream(room, owner, canonical_live_url(current_url) or current_url,
                                   effective, resolution)""",
         """                info = room_stream(room, owner, canonical_live_url(current_url) or current_url,
                                   effective, resolution)
                window.offer(info, room, owner, time.monotonic(), response_url=response_url)""")
    once("""        while time.monotonic() < deadline and best is None:
            if profile_fallback and time.monotonic() >= follow_until:
                break""", """        while time.monotonic() < min(deadline, window.until):""")
    once("raw = ws.recv(timeout=min(1.0, max(.05, deadline - time.monotonic())))",
         "raw = ws.recv(timeout=min(.5, max(.05, min(deadline, window.until) - time.monotonic())))")
    once('if best is None and snapshot.get("login_required"):',
         'if window.main is None and snapshot.get("login_required"):')
    once("""        if profile_fallback is not None:
            if best is None:
                best = profile_fallback
            elif (best.room_id and best.room_id == profile_fallback.room_id
                    and best.page_url == profile_fallback.page_url):
                best.aix_candidates.extend(profile_fallback.aix_candidates)""",
         """        check_recording_cancelled()
        best = window.finish()""")
    once("""        while time.monotonic() < ck_deadline:
            try:""", """        while time.monotonic() < ck_deadline:
            check_recording_cancelled()
            try:""")
    return text


def install(module):
    path = Path(module) / "adapters" / "douyin_cdp.py"
    source = rewrite(path.read_text(encoding="utf-8"))
    compile(source, str(path), "exec")
    shutil.copyfile(Path(__file__).with_name("room_window.py"), path.with_name("room_window.py"))
    path.write_text(source, encoding="utf-8")
