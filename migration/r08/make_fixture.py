"""Generate a synthetic Python 1.11.0 source and its expected readback."""
import json
import os
import shutil
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "source"))
from desktop import AppApi, atomic_json, read_json
from qianchuan_batch_archive import read, write
import qianchuan_batch_journal as journal
from qianchuan_roster_cache import RosterCache
from qianchuan_service import QianchuanService


def main(root):
    assert Path(os.environ["LOCALAPPDATA"]).parent == root
    assert Path(os.environ["APPDATA"]).parent == root
    old, working = root / "legacy-copy", root / "fixture-builder"
    old.mkdir()
    working.mkdir()
    owner, batch, item, product = "111111", "fixture-batch", "fixture-item", "90000001"
    session = {
        "items": [{"id": "image-1", "path": r"Z:\r08-fixture\old.jpg"}],
        "output": r"Z:\r08-fixture\output",
        "session": {"tool": "photo-editor", "watermark": {"output_format": "保持原格式"}},
    }
    atomic_json(old / "session.json", session)
    atomic_json(old / "preferences.json", {"theme": "dark", "reduce_motion": True, "unmapped": "discard-marker",
                                           "access_token": "synthetic-secret-marker"})
    atomic_json(old / "watermark_presets.json", [{"id": "preset-1", "name": "样例预设", "config": {"opacity": 65}}])
    atomic_json(old / "history.json", [{"id": "completed-1", "total": 1, "success": 1}])
    atomic_json(old / "last_job.json", {"id": "disk-job", "running": True, "done": 1,
                                        "results": [{"path": r"Z:\r08-fixture\out.png"}]})
    atomic_json(old / "template.json", {"version": 1, "tool": "compressor", "config": {"width": 400}})
    atomic_json(old / "future.json", {"version": 9, "tool": "watermark", "config": {"opacity": 90}})
    (old / "千川本机授权.db").write_bytes(b"synthetic-secret-marker")
    (old / "studio.sqlite").write_bytes(b"excluded-tool-marker")
    service = QianchuanService(working)
    with service.database() as db:
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA wal_autocheckpoint=0")
        db.execute("ALTER TABLE qc_workbench_batch_items RENAME TO temporary_items")
        db.execute("""CREATE TABLE qc_workbench_batch_items (
            batch TEXT, position INTEGER, account TEXT, product TEXT, name TEXT,
            stage TEXT, plan TEXT, message TEXT, PRIMARY KEY(batch,product))""")
        db.execute("DROP TABLE temporary_items")
        db.execute("ALTER TABLE qc_workbench_batches ADD COLUMN experimental TEXT")
        db.execute("CREATE TABLE grant_state (id INTEGER PRIMARY KEY, encrypted BLOB)")
        db.execute("INSERT INTO grant_state VALUES (1,?)", (b"synthetic-secret-marker",))
        db.execute("CREATE TABLE future_table (id INTEGER PRIMARY KEY)")
        db.execute("INSERT INTO qc_workbench_batches VALUES (?,?,?,?,?,?)",
                   (batch, owner, json.dumps({"account_ids": ["fixture-handle"]}), 101.0, 1, "discard-marker"))
        db.execute("INSERT INTO qc_workbench_batch_items VALUES (?,?,?,?,?,?,?,?)",
                   (batch, 0, owner, product, item, "unknown", "", "fixture-message"))
        RosterCache._tables(db)
        db.execute("INSERT INTO qc_roster_observations VALUES (?,?,?,?,?)",
                   (owner, product, 103.0, '["fixture-handle"]', '{"roster_complete":true,"accounts":[]}'))
        write(db, batch, owner, {"run_token": "synthetic-run", "title": "测试存档", "archived": True})
        journal.begin(db, batch, owner, [item], "remaining", False, lambda: 104)
        journal.attempt(db, batch, owner, item, lambda: 105)
        journal.submission_event(db, batch, owner, item, "receipt_timeout", lambda: 106)
        db.commit()
        expected_archive = read(db, batch, owner)
        expected_archive.pop("run_token")
        expected_item = dict(db.execute("SELECT * FROM qc_workbench_batch_items").fetchone())
        expected_prefs = read_json(old / "preferences.json", {})
        expected_prefs = {key: expected_prefs[key] for key in ("theme", "reduce_motion")}
        expected_job = read_json(old / "last_job.json", {})
        expected_job.update(running=False, interrupted=True, cancelled=True)
        # Copy committed frames before the last Python connection can checkpoint.
        for suffix in ("", "-wal", "-shm"):
            source = working / ("qianchuan.sqlite3" + suffix)
            shutil.copyfile(source, old / source.name)
        assert (old / "qianchuan.sqlite3-wal").stat().st_size > 32
    # The database file by itself lacks the WAL-only row.
    with sqlite3.connect(working / "baseline.sqlite") as baseline:
        shutil.copyfile(old / "qianchuan.sqlite3", working / "baseline.sqlite")
        assert baseline.execute("SELECT count(*) FROM qc_workbench_batches").fetchone() == (0,)
    atomic_json(root / "expected.json", {
        "preferences": expected_prefs, "item": expected_item, "archive": expected_archive,
        "session": AppApi._migrate_session(session["session"]), "last_job": expected_job,
    })


if __name__ == "__main__":
    main(Path(sys.argv[1]))
