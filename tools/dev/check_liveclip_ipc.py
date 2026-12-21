"""Exercise the live workspace through the real main WebView and Tauri ACL on Windows.

Use a test-doubles binary built with release-bundle and its adjacent runtime.
The background flag is rejected by the production app before it opens a window.
Uses disposable paused rooms and synthetic recordings. No platform or AI request is submitted.
Set AIXKOM_QUICK_TEST_WAV to a synthetic Chinese WAV describing 直筒裤 to exercise
the bundled speech worker, rule engine and local draft encoder as well.
Set AIXKOM_MINOR_SAMPLE to a synthetic MP4 with a recoverable picture error to
exercise strict rejection followed by an explicit retry in the library.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "migration" / "r05"))
import compare_bridge as harness


def probe(ffprobe, path):
    result = subprocess.run([
        ffprobe, "-v", "error", "-count_frames", "-show_entries",
        "format=duration:format_tags=comment:stream=codec_type,codec_name,nb_read_frames",
        "-of", "json", path,
    ], check=True, capture_output=True, timeout=40, creationflags=subprocess.CREATE_NO_WINDOW)
    assert not result.stderr, result.stderr
    return json.loads(result.stdout)


def check_quick_cut(page, bridge, ffprobe, scratch, source):
    initial = page.invoke("liveclip_quick_cut", {"request": {"action": "list"}})
    assert not initial["batch"] and not initial["running"]
    output = Path(initial["folder"]).resolve()
    assert output.is_relative_to(scratch.resolve()), f"unexpected test output root: {output}"
    # Match the full canonical RulePack, including defaults, for digest verification.
    rules = {
        "products": [{"id": "trousers", "name": "直筒裤", "sku": "", "aliases": ["前片", "面料"]}],
        "keep": [], "exclude": ["下单"], "downrank": [], "excluded_ids": [], "conflicts": [],
        "merge_gap_ms": 3000, "min_duration_ms": 1000, "max_duration_ms": 90000,
    }
    version = bridge("liveclip_write_rule_version",
                     {"request_id": "quick-test-rules", "expected_revision": 0},
                     {"Create": {"display_name": "直筒裤测试", "rules": rules}})
    media_id = source["media_id"]
    assert not bridge("liveclip_transcripts", media_id)
    # Use the actual checked rows and button, including the pending-import source shape.
    harness.wait_until(lambda: page.eval("""!!document.querySelector('.lc-quick select[aria-label="剪辑规则包"]')"""), timeout=25)
    assert page.eval("""(() => {
        const names = [];
        for (const row of document.querySelectorAll('.lc-cut-row[data-state]')) {
            const name = row.querySelector('label span').textContent;
            const check = row.querySelector('input');
            if (check.checked !== (name === '拖入录像 1.mp4')) check.click();
            if (check.checked) names.push(name);
        }
        return names;
    })()""") == ["拖入录像 1.mp4"]
    assert page.click("一键开始剪辑")
    harness.wait_until(lambda: page.invoke("liveclip_quick_cut", {"request": {"action": "list"}})["batch"], timeout=10)
    previous = None

    def finished():
        nonlocal previous
        status = page.invoke("liveclip_quick_cut", {"request": {"action": "list"}})
        assert not status.get("issue"), status.get("issue")
        batch = status["batch"]
        item, = batch["items"]
        if previous != item["step"]:
            previous = item["step"]
            print("quick cut:", previous, flush=True)
        assert item["step"] not in ("failed", "empty", "cancelled"), item
        if not batch["complete"] or status["running"]:
            time.sleep(0.8)
            return None
        assert item["step"] == "done" and item["saved"] > 0 and not item.get("error"), item
        return Path(status["folder"]), item["saved"]

    folder, saved = harness.wait_until(finished, timeout=300)
    tracks = bridge("liveclip_transcripts", media_id)
    track, = [row for row in tracks if row["state"] == "complete" and row["source"] == "asr"]
    assert track["segments"]
    jobs = bridge("liveclip_tasks", {"kind": "rules", "limit": 50}, None)["items"]
    reports = [bridge("liveclip_rules_report", job["task_id"]) for job in jobs if job["state"] == "succeeded"]
    report, = [row for row in reports if row and row["media_id"] == media_id]
    assert report["transcript_revision_id"] == track["transcript_id"]
    assert report["rule_version_id"] == version["rule_version_id"]
    spans = [c["time"] for c in report["candidates"] if c["product_key"] == "trousers"]
    assert spans and not bridge("liveclip_exports"), "expected review copies only"
    markers = {
        "AIXKOM-draft-" + hashlib.sha256(
            f"draft-v1/{source['sha256']}/{span['start_ms']}/{span['end_ms']}".encode()
        ).hexdigest(): (span["end_ms"] - span["start_ms"]) / 1000
        for span in spans
    }
    assert folder.is_absolute() and folder.is_dir() and folder.resolve().parent == output, folder
    outputs = sorted(folder.rglob("*.mp4"))
    assert len(outputs) == saved == len(markers), outputs
    drafts = []
    for path in outputs:
        info = probe(ffprobe, path)
        frames = {(s["codec_type"], s["codec_name"]): int(s["nb_read_frames"]) for s in info["streams"]}
        assert frames["video", "h264"] > 0 and frames["audio", "aac"] > 0, frames
        duration = float(info["format"]["duration"])
        marker = info["format"]["tags"]["comment"]
        assert marker in markers and abs(duration - markers.pop(marker)) < 0.25, info
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        assert digest != source["sha256"].lower()
        drafts.append({"duration_seconds": duration, "sha256": digest})
    print(f"quick cut: {len(track['segments'])} ASR cues, {len(spans)} matches, {saved} playable drafts", flush=True)
    assert track.get("backend") in ("cuda","cpu","mixed")
    assert source.get("display_name") == "拖入录像 1.mp4" and "×" in source.get("resolution","")
    page.invoke("liveclip_quick_cut", {"request": {"action": "subtitles", "sources": [{"media_id": media_id}]}})
    srt_folder, count = harness.wait_until(finished, timeout=30)
    assert count == 1 and srt_folder.resolve().parent == output and srt_folder != folder
    srt, = list(srt_folder.glob("*.srt"))
    content = srt.read_text(encoding="utf-8-sig")
    assert "拖入录像 1" in srt.name and content.count(" --> ") == len(track["segments"])
    assert not list(srt_folder.rglob("*.mp4"))
    assert bridge("liveclip_tasks", {"kind": "rules", "limit": 50}, None)["items"] == jobs
    return {"asr_segments": len(track["segments"]), "matches": len(spans), "drafts": drafts,
            "srt_cues":content.count(" --> "), "backend":track["backend"]}


def check_task_history(page, bridge, videos, originals, with_speech):
    """Check names against the imported bytes and hide only disposable task records."""
    def history():
        rows = page.invoke("liveclip_task_history", {"request": {"action": "list"}})["items"]
        by_id = {row["task"]["task_id"]: row for row in rows}
        assert len(by_id) == len(rows), "duplicate task in history"
        return by_id

    def change(action, rows, ids):
        targets = [{"task_id": key, "revision": rows[key]["task"]["revision"]} for key in sorted(ids)]
        result = page.invoke("liveclip_task_history", {"request": {"action": action, "targets": targets}})
        assert result["changed"] == len(targets), result
        updated = history()
        assert updated.keys() == rows.keys(), "clearing history changed the underlying task list"
        assert bridge("liveclip_media", 50, None) == media, "clearing history changed the library"
        return updated

    media = bridge("liveclip_media", 50, None)
    names_by_hash = {originals[path]: path.name for path in videos}
    names = {row["media_id"]: names_by_hash[row["sha256"].lower()] for row in media}
    rows = history()
    assert not any(row["removed"] for row in rows.values())
    imports = {}
    linked = set()
    for key, row in rows.items():
        kind = row["task"]["kind"]
        if row["operation"] or kind not in ("import", "transcribe", "rules"):
            continue
        assert row["task"]["state"] == "succeeded", row
        assert any("\u4e00" <= ch <= "\u9fff" for ch in row["title"]), row
        if kind == "import":
            progress = bridge("liveclip_local_import_progress", key)
            media_id, = progress["media_ids"]
            assert row["names"] == [names[media_id]], row
            imports[key] = media_id
        elif with_speech:
            # Saving the pack is also a rules task but has no source recording.
            if kind == "rules" and not bridge("liveclip_rules_report", key):
                continue
            assert row["names"] == [videos[0].name], row
            linked.add(kind)
    assert len(imports) == 3 and set(imports.values()) == names.keys(), imports
    if with_speech:
        assert linked == {"transcribe", "rules"}, linked

    single = {next(iter(imports))}
    rows = change("remove", rows, single)
    assert {key for key, row in rows.items() if row["removed"]} == single
    rows = change("restore", rows, single)
    assert not any(row["removed"] for row in rows.values())
    terminal = {key for key, row in rows.items() if row["task"]["state"] in ("succeeded", "failed", "cancelled")}
    assert terminal.issuperset(imports)
    rows = change("remove", rows, terminal)
    assert {key for key, row in rows.items() if row["removed"]} == terminal
    rows = change("restore", rows, terminal)
    assert not any(row["removed"] for row in rows.values())
    print(f"task history: 3 named imports, removed and restored 1 then {len(terminal)}, library intact", flush=True)
    return {"imports": len(imports), "linked": sorted(linked), "removed_and_restored": len(terminal)}


def check_minor_sample(page, bridge, sample, scratch, root, library, media, import_one):
    def digest(path):
        with path.open("rb") as source:
            return hashlib.file_digest(source, "sha256").hexdigest()

    original = Path(sample).resolve(strict=True)
    expected = digest(original)
    trial = scratch / "试用画面瑕疵.mp4"
    shutil.copyfile(original, trial)
    existing = media()
    prior = set(root.glob("*/source.bin"))
    key = import_one(trial, "failed")
    failed = library()
    assert failed[key]["can_retry_minor"] and not failed[key]["minor"], failed[key]
    refs = set(root.glob("*/source.bin"))
    snapshot, = refs - prior
    assert digest(snapshot) == expected and not snapshot.samefile(trial)
    identity = snapshot.stat()

    # Scope the first click to this file, as other failed jobs may also allow retries.
    harness.wait_until(lambda: page.eval("""(() => {
        const rows = [...document.querySelectorAll('.lc-cut-row[data-state="failed"]')]
            .filter(row => row.textContent.includes('试用画面瑕疵.mp4'));
        if (rows.length !== 1) return false;
        const button = [...rows[0].querySelectorAll('button')].find(b => b.textContent.trim() === '容错重试');
        if (!button || button.disabled) return false;
        button.click();
        return true;
    })()"""), timeout=30)
    harness.wait_until(lambda: page.click("确认容错重试"), timeout=15)

    def retried():
        rows = library()
        assert rows.keys() == failed.keys(), "retry added a duplicate library record"
        row = rows[key]
        if row["revision"] == failed[key]["revision"]:
            return None
        assert row["state"] not in ("failed", "cancelled"), row
        return row if row["state"] == "succeeded" and row["minor"] else None

    row = harness.wait_until(retried, timeout=60)
    assert row["media_id"] and not row["error"] and not row["removed"], row
    progress = bridge("liveclip_local_import_progress", key[0])
    assert progress["total"] == 1 and progress["media_ids"] == [row["media_id"]], progress
    updated = media()
    added = updated.pop(row["media_id"])
    assert updated == existing and added["sealed"] and added["sha256"].lower() == expected
    assert set(root.glob("*/source.bin")) == refs, "retry allocated another snapshot reference"
    assert os.path.samestat(identity, snapshot.stat()) and snapshot.samefile(snapshot.with_name("sealed.mp4"))
    assert digest(original) == digest(trial) == digest(snapshot) == expected
    print("library: strict rejection, confirmed picture-error retry, same task and same snapshot OK", flush=True)
    return {"strict_failed": True, "minor": True, "same_task": True, "same_snapshot": True}


def check_library_history(page, bridge, drop, scratch, videos, ffmpeg):
    """Exercise independent library visibility, failed-task sync and native re-import."""
    def library():
        rows = page.invoke("liveclip_quick_cut", {"request": {"action": "list"}})["imports"]
        records = {(r["task_id"], r["ordinal"]): r for r in rows}
        assert len(records) == len(rows), "duplicate library record"
        assert all(isinstance(r[field], bool) for r in rows for field in ("removed", "can_retry", "can_retry_minor"))
        return records

    def media():
        return {row["media_id"]: row for row in bridge("liveclip_media", 50, None)}

    def hidden(rows):
        return {key for key, row in rows.items() if row["removed"]}

    def change(action, keys, expected_hidden):
        before = library()
        files = media()
        targets = [{"task_id": key[0], "revision": before[key]["revision"]} for key in keys]
        if action.startswith("library_"):
            for target, key in zip(targets, keys):
                target["ordinal"] = key[1]
        result = page.invoke("liveclip_task_history", {"request": {"action": action, "targets": targets}})
        assert result["changed"] == len(targets), result
        after = library()
        assert before.keys() == after.keys() and hidden(after) == expected_hidden, (action, after)
        assert media() == files, "a visibility change affected managed media"
        if action in ("remove", "restore"):
            tasks = page.invoke("liveclip_task_history", {"request": {"action": "list"}})["items"]
            removed = {r["task"]["task_id"] for r in tasks if r["removed"]}
            assert removed == ({key[0] for key in keys} if action == "remove" else set()), tasks

    def import_one(path, expected):
        before = library()
        files = media()
        drop(path)

        def settled():
            rows = library()
            new = rows.keys() - before.keys()
            if not new:
                return None
            key, = new
            row = rows[key]
            if row["state"] not in ("failed", "succeeded", "cancelled"):
                return None
            assert row["display_name"] == path.name and row["state"] == expected, row
            assert before.keys() <= rows.keys() and hidden(rows) == hidden(before), rows
            return key, row

        key, row = harness.wait_until(settled, timeout=45)
        updated = media()
        if expected == "failed":
            assert row["error"] and row["media_id"] is None and updated == files, row
        else:
            added, = updated.keys() - files.keys()
            assert added == row["media_id"] and updated[added]["sealed"], row
            assert updated.pop(added)["sha256"].lower() == hashlib.sha256(path.read_bytes()).hexdigest()
            assert updated == files, "re-import changed an earlier medium"
        return key

    initial = library()
    assert len(initial) == 3 and not hidden(initial), initial
    ready = list(initial)
    single = ready[:1]
    change("library_remove", single, set(single))
    change("library_restore", single, set())
    change("library_remove", ready, set(ready))
    change("library_restore", ready, set())

    # A truncated copy and a valid remux share a basename, never the same bytes.
    repaired = scratch / "修复样本.mp4"
    subprocess.run([
        ffmpeg, "-v", "error", "-n", "-nostdin", "-i", videos[1], "-map", "0", "-c", "copy",
        "-metadata", "title=remux-test", repaired,
    ], check=True, timeout=25, creationflags=subprocess.CREATE_NO_WINDOW)
    damaged = scratch / "损坏样本" / repaired.name
    damaged.parent.mkdir()
    payload = repaired.read_bytes()
    damaged.write_bytes(payload[:20])
    failed = import_one(damaged, "failed")
    # Clearing a failed task hides the failed row. A successful recording stays available.
    change("remove", [failed, ready[0]], {failed})
    change("restore", [failed, ready[0]], set())
    change("library_remove", [failed], {failed})
    change("library_restore", [failed], set())
    change("library_remove", [failed], {failed})
    fixed = import_one(repaired, "succeeded")
    assert fixed[0] != failed[0]

    # A second drop retains its own task and medium but shares only managed bytes.
    duplicate = videos[-1]
    previous, = [key for key, row in initial.items() if row["display_name"] == duplicate.name]
    change("library_remove", [previous], {failed, previous})
    repeated = import_one(duplicate, "succeeded")
    assert repeated[0] != previous[0] and hidden(library()) == {failed, previous}
    root = (scratch / "isolated" / "liveclip-v2" / "media").resolve(strict=True)
    assert root.is_relative_to(scratch.resolve())
    content = duplicate.read_bytes()
    snapshots = [p for p in root.glob("*/source.bin") if p.read_bytes() == content]
    assert len(snapshots) == 2 and snapshots[0].samefile(snapshots[1]), "expected shared snapshot bytes"
    assert not duplicate.samefile(snapshots[0]), "a snapshot must never link the user's original"
    assert all(p.samefile(p.with_name("sealed.mp4")) for p in snapshots)
    assert repaired.read_bytes() == payload and damaged.read_bytes() == payload[:20]
    print("library: hide/restore, failed-task sync, same-name repair and managed hard links OK", flush=True)
    result = {"failed_synced": True, "same_name_repaired": True, "managed_links": 4}
    if sample := os.environ.get("AIXKOM_MINOR_SAMPLE"):
        result["minor_retry"] = check_minor_sample(page, bridge, sample, scratch, root, library, media, import_one)
    return {**result, "media": len(media())}


def check_video_drops(page, executable, scratch):
    ffmpeg = executable.parent / "runtime/liveclip/bin/ffmpeg.exe"
    ffprobe = ffmpeg.with_name("ffprobe.exe")
    speech = os.environ.get("AIXKOM_QUICK_TEST_WAV")
    videos = []
    for index, color in enumerate(("red", "green", "blue"), 1):
        path = scratch / f"拖入录像 {index}.mp4"
        duration = 1.5
        audio = ["-f", "lavfi", "-i", f"sine=frequency={330 * index}:sample_rate=48000:duration=1.5"]
        pad = []
        if index == 1 and speech:
            # End both tracks on a whole second so every video frame has audio coverage.
            wav = Path(speech).resolve(strict=True)
            duration = math.ceil(float(probe(ffprobe, wav)["format"]["duration"]))
            audio = ["-i", wav]
            pad = ["-af", "apad", "-ar", "48000", "-t", str(duration)]
        subprocess.run([
            ffmpeg, "-nostdin", "-v", "error", "-n",
            "-f", "lavfi", "-i", f"color=c={color}:s=320x180:r=24:d={duration}",
            *audio, *pad,
            "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast",
            "-pix_fmt", "yuv420p", "-c:a", "aac", path,
        ], check=True, timeout=25, creationflags=subprocess.CREATE_NO_WINDOW)
        videos.append(path)
    note = scratch / "非视频.txt"
    note.write_text("不应导入", encoding="utf-8")
    originals = {path: hashlib.sha256(path.read_bytes()).hexdigest() for path in [*videos, note]}
    assert len({originals[path] for path in videos}) == 3

    def bridge(method, *args):
        reply = page.bridge(method, *args)
        assert reply["ok"], (method, reply)
        return reply["data"]

    def imports():
        return bridge("liveclip_tasks", {"kind": "import", "limit": 50}, None)["items"]

    def media():
        return bridge("liveclip_media", 50, None)

    def drop(*paths):
        bridge("r05_test_drop", [str(p) for p in paths])

    def verify_sealed(count):
        def complete():
            tasks = imports()
            assert not any(t["state"] in ("failed", "cancelled") for t in tasks), tasks
            if not tasks or any(t["state"] != "succeeded" for t in tasks):
                return False
            rows = media()
            assert len(rows) <= count, rows
            return rows if len(rows) == count and all(r["sealed"] for r in rows) else None

        rows = harness.wait_until(complete, timeout=45)
        assert len({row["media_id"] for row in rows}) == count
        assert {row["sha256"].lower() for row in rows} == {originals[p] for p in videos[:count]}, rows
        assert all(row["recording_id"] is None and row["duration_ms"] > 0 for row in rows)
        return rows

    assert not media() and not imports()
    # Wait for actual native event delivery before checking that Settings ignored the drop.
    page.eval("""(() => {
        window.testDropDelivered = false;
        window.addEventListener('aixkom-files-dropped', () => window.testDropDelivered = true, {once:true});
        return true;
    })()""")
    drop(videos[2])
    harness.wait_until(lambda: page.eval("window.testDropDelivered"))
    time.sleep(0.75)
    assert not imports() and not media(), "a drop outside the library started an import"
    assert page.click("录像与项目")
    harness.wait_until(lambda: page.eval("""[...document.querySelectorAll('.lc-page:not([hidden]) h2')]
        .some(h=>h.textContent.trim()==='录像与项目')"""))
    drop(videos[0])
    first, = verify_sealed(1)
    drop(videos[1], note, videos[1], videos[2])
    verify_sealed(3)
    harness.wait_until(lambda: page.eval("""(() => {
        const result = document.querySelector('.lc-drop-results');
        return !!result && result.querySelectorAll('li[data-state=succeeded]').length===2
            && result.querySelectorAll('li[data-state=skipped]').length===1
            && result.textContent.includes('非视频.txt')
            && document.querySelector('.lc-quick')?.textContent.includes('一键开始剪辑');
    })()"""))
    print("drop results: two successful videos and one skipped text file", flush=True)
    summary = {"sealed": 3, "originals_intact": True, "ignored_outside_library": True}
    if speech:
        summary["quick_cut"] = check_quick_cut(page, bridge, ffprobe, scratch, first)
    summary["task_history"] = check_task_history(page, bridge, videos, originals, bool(speech))
    summary["library_history"] = check_library_history(page, bridge, drop, scratch, videos, ffmpeg)
    for path, digest in originals.items():
        assert path.is_file() and hashlib.sha256(path.read_bytes()).hexdigest() == digest, path
    print("native drops: settings ignored, single and mixed batch sealed 3, originals intact", flush=True)
    return summary


def check(executable, scratch):
    harness.EXE = executable
    harness.TITLE = "AIXKOM电商工具箱（自用版）"
    data = scratch / "isolated"
    data.mkdir()
    with harness.launch(scratch, data, interactive=False) as (_, _, page):
        info = page.invoke("app_info")
        assert Path(info["data_root"]).resolve() == data.resolve(), "unexpected app data root"
        assert page.invoke("ping") == "pong"

        def call(command, **request):
            return page.invoke(command, {"request": request})

        assert call("liveclip_douyin", action="list")["rooms"] == []
        ai = call("liveclip_ai", action="get")
        assert "has_key" in ai and "api_key" not in ai
        print("main WebView2: liveclip_douyin.list and liveclip_ai.get OK", flush=True)

        ids = set()
        for i in range(5):
            created = call(
                "liveclip_douyin", action="add", name=f"离线测试 {i+1}",
                url=f"https://www.douyin.com/user/OfflineTestRoom_{i+1}",
                start=False, transcribe=False, interval=60, quality="原画",
            )
            ids.add(created["room_id"])
        assert len(ids) == 5
        rooms = call("liveclip_douyin", action="list")
        assert not rooms["issue"], rooms["issue"]
        assert {r["room_id"] for r in rooms["rooms"]} == ids
        assert all(not r["armed"] and r["status"] == "paused" for r in rooms["rooms"])
        harness.wait_until(lambda: page.click("录制与切片"))
        harness.wait_until(lambda: page.eval("document.querySelectorAll('.lc-dy-room').length===5"))
        result = page.eval("""(async () => {
            const until = Date.now()+12000;
            const board = document.querySelector('.lc-recorder');
            while (Date.now()<until) {
              const count = [...board.querySelectorAll('.lc-dy-room button')]
                .filter(b=>b.textContent.trim()==='启用监控' && !b.disabled).length;
              const alerts = [...board.querySelectorAll('[role=alert]')].map(a=>a.textContent.trim());
              if (count===5 || alerts.length) return {enabled:count,alerts};
              await new Promise(r=>setTimeout(r,150));
            }
            return {enabled:0,alerts:['timeout']};
        })()""")
        assert result == {"enabled": 5, "alerts": []}, result
        assert page.click("新增录制")
        harness.wait_until(lambda: page.eval("!!document.querySelector('.lc-rec-dialog textarea')"))
        assert page.click("取消")
        print("monitor page: five paused rooms, five enabled controls, no alerts, add dialog OK", flush=True)
        assert page.eval("""(() => {
            const button = document.querySelector('.lc-tabs [aria-label="设置"]');
            button?.click(); return !!button;
        })()""")
        harness.wait_until(lambda: page.eval(
            """[...document.querySelectorAll('.lc-page:not([hidden]) button')]
            .some(b=>b.textContent.trim()==='测试连接')"""
        ))
        assert page.eval("!document.body.innerText.includes('not allowed by ACL')")
        print("AI settings loaded without remote requests", flush=True)
        drops = check_video_drops(page, executable, scratch)
        ipc = ["liveclip_douyin", "liveclip_ai", "liveclip_drop_media", "liveclip_media", "liveclip_tasks", "liveclip_quick_cut",
               "liveclip_task_history", "liveclip_local_import_progress"]
        if "quick_cut" in drops:
            ipc.extend(["liveclip_write_rule_version", "liveclip_transcripts",
                        "liveclip_rules_report", "liveclip_exports"])
        return {"isolated": True, "ipc": ipc, "drops": drops, **result}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("exe", type=Path)
    args = parser.parse_args()
    # Edge update jobs can briefly hold a BITS file after WebView closes.
    folder = tempfile.TemporaryDirectory(prefix="aixkom-liveclip-ipc-")
    try:
        result = check(args.exe.resolve(strict=True), Path(folder.name))
    finally:
        for attempt in range(6):
            try:
                folder.cleanup()
                break
            except PermissionError as exc:
                if getattr(exc, "winerror", 0) != 32 or not Path(exc.filename).parent.name.startswith("msedgeedge_BITS_"):
                    raise
                if attempt == 5:
                    print("WebView updater still holds a temporary file in", folder.name, file=sys.stderr)
                else:
                    time.sleep(1)
    print(json.dumps(result, ensure_ascii=False))

