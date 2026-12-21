"""Keep public Douyin profile fields current in the isolated recorder build."""


def install(module):
    def once(before, after):
        nonlocal text
        if text.count(before) != 1:
            raise ValueError(f"Check {path.name} before packaging: {before[:75]}")
        text = text.replace(before, after, 1)

    def save():
        compile(text, str(path), "exec")
        path.write_text(text, encoding="utf-8")

    path = module / "adapters/douyin_data.py"
    text = path.read_text(encoding="utf-8")
    # The web profile and player return different field spellings and shapes.
    once('    name = owner.get("nickname") or fallback_name',
         '    name = owner.get("nickname") or owner.get("nickName") or fallback_name')
    once('''    for key in ("avatar_thumb", "avatarThumb", "avatar_medium", "avatar_larger", "avatar_168x168"):
        value = as_object(owner.get(key))
        urls = value.get("url_list") or value.get("urlList") or []''',
         '''    for key in ("avatar_thumb", "avatarThumb", "avatar_medium", "avatarMedium",
                "avatar_larger", "avatarLarger", "avatar_168x168", "avatar168x168",
                "avatar_url", "avatarUrl", "avatar"):
        raw = owner.get(key)
        value = as_object(raw)
        urls = value.get("url_list") or value.get("urlList") or [value.get("url") or raw]''')
    once('''            if isinstance(url, str) and len(url) <= 4096 and urlparse(url).scheme in ("http", "https"):
                avatar = url
                break''', '''            if not isinstance(url, str) or not 0 < len(url) <= 4096:
                continue
            try:
                parsed = urlparse(url)
                if (parsed.scheme in ("http", "https") and parsed.hostname and not parsed.username
                        and not parsed.password and not any(c.isspace() for c in url)):
                    avatar = url
                    break
            except ValueError:
                continue''')
    save()

    path = module / "adapters/douyin_cdp.py"
    text = path.read_text(encoding="utf-8")
    once('    identity = {}\n', '''    identity = {}
    priority = {}

    def remember(fields, rank):
        # Never tie profile freshness to which variant happens to win the
        # video probe. Prefer the exact profile, then the live API, then SSR.
        for key, value in fields.items():
            if value and rank >= priority.get(key, 0):
                identity[key] = value
                priority[key] = rank

    def empty_entry(payload, response_url):
        # A closed room can have data.data=[] plus a public account. Ignore
        # suggestions, redirected pages and unbound top-level users.
        response = urlparse(response_url)
        data = as_object(payload.get("data"))
        if (window.main or window.preview or match.broadcast or not match.web
                or canonical_live_url(current_url) != "https://live.douyin.com/" + match.web
                or response.hostname != "live.douyin.com"
                or response.path.rstrip("/") != "/webcast/room/web/enter"
                or parse_qs(response.query).get("web_rid") != [match.web]
                or data.get("data") != []):
            return
        user = as_object(data.get("user"))
        if str(user.get("web_rid") or user.get("webRid") or "") != match.web:
            return
        if match.profile and str(user.get("sec_uid") or user.get("secUid") or "") != match.profile:
            return
        if match.author and str(user.get("uid") or user.get("id_str") or user.get("id") or "") != match.author:
            return
        remember(broadcaster_metadata(user), 2)
''')
    once('                    identity.update({key: value for key, value in verified_user.items() if value})',
         '                    remember(verified_user, 3)')
    once('''            if selected is None:
                return''', '''            if selected is None:
                empty_entry(payload, response_url)
                return''')
    once('''            identity.update({key: value for key, value in broadcaster_metadata(
                owner, room.get("anchor_name") or "").items() if value})''',
         '''            live_api = urlparse(response_url).path.rstrip("/") == "/webcast/room/web/enter"
            remember(broadcaster_metadata(owner, room.get("anchor_name") or ""), 2 if live_api else 1)''')
    once('            except StreamOffline as offline:\n',
         '            except StreamOffline as offline:\n                offline.metadata.update(identity)\n')
    # A document title alone has no room or user ID. Never persist it.
    once('''                    if urlparse(current_url).hostname in {"webcast.amemv.com", "live.douyin.com", "v.douyin.com"}:
                        label = re.fullmatch(r"(.{1,80})的直播", str(snapshot.get("shareTitle") or "").strip())
                        if label and not identity.get("anchor"):
                            identity["anchor"] = label[1].strip()
''', '')
    once('''        best.anchor = best.anchor or identity.get("anchor", "")
        best.avatar = best.avatar or identity.get("avatar", "")''',
         '''        best.anchor = identity.get("anchor") or best.anchor
        best.avatar = identity.get("avatar") or best.avatar''')
    save()

    path = module / "services/quality_guard.py"
    text = path.read_text(encoding="utf-8")
    once('                        info = other\n',
         '''                        # A direct fallback may have better video but older profile fields.
                        other.anchor = info.anchor or other.anchor
                        other.avatar = info.avatar or other.avatar
                        info = other
''')
    once('    def _consider(self):',
         '''    def _sync_public_profile(self, info):
        from ..db import session_scope
        from ..models import RecordTask
        from .recording_naming import removal_guard
        owner = self.owner
        fields = {key: getattr(info, key) for key in ("anchor", "avatar")
                  if getattr(info, key, "") and getattr(info, key) != getattr(owner.info, key, "")}
        if not fields or self.cancel.is_set() or owner.stop_flag.is_set():
            return
        # An old worker must never write into a stopped or retargeted row.
        # Keep naming_anchor, active output paths and URL immutable here.
        with removal_guard(), session_scope() as session:
            row = session.get(RecordTask, owner.task_id)
            if (not row or row.removed or row.status != "recording" or _target(row) != self.target
                    or self.cancel.is_set() or owner.stop_flag.is_set()):
                return
            for key, value in fields.items():
                setattr(row, key, value)
        for key, value in fields.items():
            setattr(owner.info, key, value)

    def _consider(self):''')
    log = '        _log(owner.task_id, event, self.current, proposed,'
    once(log, '''        if match:
            try:
                self._sync_public_profile(info)
            except Exception:
                # A transient DB error must not interrupt a recording or an upgrade.
                _log(owner.task_id, "profile_sync_failed", self.current)
''' + log)
    save()
