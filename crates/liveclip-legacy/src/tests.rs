use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use liveclip_service::{
    ErrorCode, LegacyCompatibility, LegacyImportService, LegacyPreview, LegacyPreviewPort,
    SubmissionReceipt, TaskResult, TaskState,
};
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::*;

const STUDIO: &str = "data/studio.sqlite";
const RECORDER: &str = "data/recorder/rlive.db";
const ARTICLE: &str = "data/recorder/article-numbers.sqlite3";
const SECRET: &str = "synthetic_private_marker_028";
const TIME: &str = "2026-12-01T04:05:06.123Z";

struct Stopped;
impl WorkspaceAccess for Stopped {
    type StopGuard = ();

    fn acquire_stopped(&self, _: &Path) -> TaskResult<(String, ())> {
        Ok(("fixture-workspace".to_owned(), ()))
    }
}

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(fixture.path().join("data/recorder")).unwrap();
        fixture
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn connect(&self, file: &str) -> Connection {
        Connection::open(self.path().join(file)).unwrap()
    }

    fn write(&self, file: &str, data: &[u8]) {
        fs::write(self.path().join(file), data).unwrap();
    }

    fn preview(&self) -> PreviewReport {
        let before = self.hashes();
        let report = LegacyAdapter::new(Stopped)
            .preview_with_report(self.path())
            .unwrap();
        assert_eq!(self.hashes(), before);
        report
    }

    fn hashes(&self) -> BTreeMap<PathBuf, String> {
        fn walk(root: &Path, dir: &Path, hashes: &mut BTreeMap<PathBuf, String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let key = path.strip_prefix(root).unwrap().to_path_buf();
                let meta = path.symlink_metadata().unwrap();
                if snapshot::is_link(&meta) {
                    hashes.insert(
                        key,
                        format!("link:{}", fs::read_link(path).unwrap().display()),
                    );
                } else if meta.is_dir() {
                    walk(root, &path, hashes);
                } else {
                    hashes.insert(
                        key,
                        format!("{:x}", Sha256::digest(fs::read(path).unwrap())),
                    );
                }
            }
        }
        let mut hashes = BTreeMap::new();
        walk(self.path(), self.path(), &mut hashes);
        hashes
    }
}

fn row<'a>(report: &'a PreviewReport, kind: &str, key: &str) -> &'a LegacyRecord {
    report
        .preview
        .records
        .iter()
        .find(|row| {
            row.source_kind == kind && row.source_key == key && row.isolation_reason.is_none()
        })
        .unwrap()
}

#[test]
fn decodes_three_183_databases_and_nested_whitelists() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path().join("videos")).unwrap();
    fixture.write("videos/sealed.mp4", b"synthetic media reference");
    {
        let db = fixture.connect(STUDIO);
        db.execute_batch("CREATE TABLE rule_packs(id TEXT PRIMARY KEY, version INTEGER, payload TEXT);
            CREATE TABLE rule_history(id INTEGER PRIMARY KEY, pack_id TEXT, version INTEGER, payload TEXT, created_at TEXT);
            CREATE TABLE rule_deleted(id TEXT PRIMARY KEY, payload TEXT, deleted_at TEXT);
            CREATE TABLE drafts(key TEXT PRIMARY KEY, payload TEXT);
            CREATE TABLE jobs(id TEXT PRIMARY KEY, payload TEXT);
            CREATE TABLE workbench_media(id TEXT PRIMARY KEY, payload TEXT);
            CREATE TABLE rule_learning(id TEXT PRIMARY KEY, payload TEXT);
            CREATE TABLE studio_audits(id TEXT PRIMARY KEY, payload TEXT);
            CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);").unwrap();
        let pack = json!({"id":"aixkom-fashion","name":"规则","version":1,
            "rules":{"products":["裤子"],"product_aliases":{"裤子":["西裤"],"token":[SECRET]},
                "keep_keywords":["版型"],"clip_constraints":{"max_clip_seconds":90,"secret":SECRET}},
            "request_headers":{"Authorization":SECRET}});
        let deleted =
            json!({"id":"removed","name":"规则","version":1,"rules":{"products":["裤子"]}});
        db.execute(
            "INSERT INTO rule_packs VALUES ('aixkom-fashion',1,?1)",
            [pack.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO rule_history VALUES (1,'aixkom-fashion',1,?1,?2)",
            params![pack.to_string(), TIME],
        )
        .unwrap();
        db.execute(
            "INSERT INTO rule_deleted VALUES ('removed',?1,?2)",
            params![deleted.to_string(), TIME],
        )
        .unwrap();
        db.execute(
            "INSERT INTO drafts VALUES ('rule-editor',?1)",
            [pack.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO drafts VALUES (?1,?2)",
            [format!("wechat-video-{SECRET}"), pack.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO jobs VALUES ('job-1',?1)",
            [json!({"id":"job-1","status":"running",
            "createdAt":TIME,"path":"videos/sealed.mp4","stage":SECRET,"llm":{"apiKey":SECRET},
            "result":{"count":2,"transcript":{"raw":SECRET}}})
            .to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workbench_media VALUES ('media-1',?1)",
            [json!({"id":"media-1","name":"原片",
            "path":"Z:\\retired\\original.mp4","size":123,"generation":2,"rename":{"to":SECRET}})
            .to_string()],
        )
        .unwrap();
        db.execute("INSERT INTO rule_learning VALUES ('learn-1',?1)", [json!({"id":"learn-1","createdAt":TIME,
            "sourcePath":"videos/sealed.mp4","packId":"aixkom-fashion","engine":"original","status":"applied",
            "actions":[{"category":"keep_keywords","term":"版型","status":"added",
                "evidence":[{"startSec":1,"endSec":2,"text":"版型","token":SECRET}]}]}).to_string()]).unwrap();
        db.execute("INSERT INTO studio_audits VALUES ('audit-1',?1)", [json!({"id":"audit-1","createdAt":TIME,
            "sourcePath":"videos/sealed.mp4","packId":"aixkom-fashion","packVersion":1,"engine":"hotclip",
            "items":[{"id":1,"startSec":1,"endSec":2,"verdict":"pass","title":"版型","unknown":SECRET}]}).to_string()]).unwrap();
        db.execute("INSERT INTO settings VALUES ('cookie',?1)", [SECRET])
            .unwrap();
    }
    {
        let db = fixture.connect(RECORDER);
        db.execute_batch("CREATE TABLE record(id INTEGER PRIMARY KEY, platform TEXT, url TEXT, options_version INTEGER,
            status TEXT, pid INTEGER, next_check_at INTEGER, request_headers TEXT, monitor_page TEXT, interval INTEGER,
            workflow_steps TEXT, anchor TEXT);
            CREATE TABLE record_completion(id TEXT PRIMARY KEY, record_id INTEGER, files TEXT, status TEXT, created_at INTEGER);
            CREATE TABLE record_naming_session(id TEXT PRIMARY KEY, record_id INTEGER, room_id TEXT, products TEXT, revision INTEGER, info TEXT);
            CREATE TABLE record_naming_asset(id TEXT PRIMARY KEY, session_id TEXT, path TEXT, status TEXT);
            CREATE TABLE record_naming_batch(id TEXT PRIMARY KEY, session_id TEXT, record_id INTEGER, assets TEXT, status TEXT, execute INTEGER);").unwrap();
        db.execute(
            "INSERT INTO record VALUES (1,'douyin',?1,2,'running',4321,654,?2,'',60,?3,'主播')",
            [
                format!("https://admin:{SECRET}@live.douyin.com/live/123?token={SECRET}#{SECRET}"),
                SECRET.to_owned(),
                json!(["transcript",{"type":"cloud_sync","directory":SECRET}]).to_string(),
            ],
        )
        .unwrap();
        let sealed = json!([{"path":"videos/sealed.mp4","size":22,"metadataPath":SECRET}]);
        db.execute(
            "INSERT INTO record_completion VALUES ('receipt',1,?1,'pending',42)",
            [sealed.to_string()],
        )
        .unwrap();
        let products = json!([{"position":1,"article_no":"A01","title":"裤子","evidence":[{"unknown":SECRET}]}]);
        db.execute(
            "INSERT INTO record_naming_session VALUES ('session',1,'123',?1,3,?2)",
            [products.to_string(), SECRET.into()],
        )
        .unwrap();
        db.execute_batch("INSERT INTO record_naming_asset VALUES ('asset','session','videos/sealed.mp4','published');
            INSERT INTO record_naming_asset VALUES ('pending','session','videos/sealed.mp4','pending');
            INSERT INTO record_naming_batch VALUES ('batch','session',1,'[\"asset\"]','done',1);").unwrap();
    }
    {
        let db = fixture.connect(ARTICLE);
        db.execute_batch("CREATE TABLE verified_article(platform TEXT,product_id TEXT,article_no TEXT,evidence TEXT,verified_at INTEGER,
            PRIMARY KEY(platform,product_id));").unwrap();
        let proof = json!([{"field":"货号","value":"A01",
            "url":format!("https://user:{SECRET}@haohuo.jinritemai.com/detail?token={SECRET}"),"path":"$.specs[1]","cookie":SECRET},
            {"field":"unknown","value":SECRET}]);
        db.execute(
            "INSERT INTO verified_article VALUES ('douyin','456','A01',?1,42)",
            [proof.to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO verified_article VALUES ('douyin','789','A01',?1,42)",
            [json!([{"field":"unknown","value":SECRET}]).to_string()],
        )
        .unwrap();
    }
    let report = fixture.preview();
    let monitor = &row(&report, "record", "1").sanitized_payload;
    assert_eq!(monitor["room_url"], "https://live.douyin.com/123");
    assert_eq!(monitor["status"], "paused");
    assert_eq!(monitor["arm"], false);
    assert_eq!(monitor["workflow_step_types"], json!(["transcript"]));
    assert_eq!(
        row(&report, "record_completion", "receipt").sanitized_payload["created_at_ms"],
        42000
    );
    assert_eq!(
        row(&report, "record_naming_session", "session").source_version,
        "3"
    );
    assert_eq!(
        row(&report, "record_naming_asset", "asset").sanitized_payload["archive_status"],
        "published"
    );
    assert_eq!(
        row(&report, "record_naming_batch", "batch").sanitized_payload["asset_ids"],
        json!(["asset"])
    );
    assert_eq!(
        row(&report, "rule_packs", "aixkom-fashion").sanitized_payload["origin_family"],
        "release_seed_family"
    );
    assert_eq!(
        row(&report, "rule_history", "1").sanitized_payload["created_at"],
        TIME
    );
    assert_eq!(
        row(&report, "rule_deleted", "removed").sanitized_payload["deleted_at"],
        TIME
    );
    assert!(
        row(&report, "jobs", "job-1").sanitized_payload["historical_only"]
            .as_bool()
            .unwrap()
    );
    assert_eq!(
        row(&report, "workbench_media", "media-1").compatibility,
        LegacyCompatibility::MissingReference
    );
    assert_eq!(
        row(&report, "rule_learning", "learn-1").sanitized_payload["actions"][0]["evidence"][0]["text"],
        "版型"
    );
    assert_eq!(
        row(&report, "studio_audits", "audit-1").sanitized_payload["items"][0]["verdict"],
        "pass"
    );
    assert_eq!(
        row(&report, "verified_article", "[\"douyin\",\"456\"]").sanitized_payload["evidence"],
        json!([{"field":"货号","value":"A01","url":"https://haohuo.jinritemai.com"}])
    );
    let wire = serde_json::to_string(&report).unwrap();
    for forbidden in [
        SECRET,
        "request_headers",
        "next_check_at",
        "4321",
        "Z:\\\\retired",
        "wechat-video",
    ] {
        assert!(!wire.contains(forbidden), "{forbidden}");
    }
    assert!(report.counts["verified_article"].unsupported >= 2);
    assert!(
        report
            .missing_files
            .iter()
            .any(|entry| entry.starts_with("外部"))
    );
}

#[test]
fn reads_pre_options_version_layout_and_reports_future_version() {
    let fixture = Fixture::new();
    let db = fixture.connect(RECORDER);
    db.execute_batch(
        "CREATE TABLE record(id INTEGER PRIMARY KEY, platform TEXT, url TEXT);
        INSERT INTO record VALUES (1,'','https://live.douyin.com/?web_rid=42&signature=secret');",
    )
    .unwrap();
    drop(db);
    let first = fixture.preview();
    assert_eq!(row(&first, "record", "1").source_version, "1");
    assert_eq!(
        row(&first, "record", "1").sanitized_payload["room_url"],
        "https://live.douyin.com/42"
    );
    let db = fixture.connect(RECORDER);
    db.execute_batch(
        "ALTER TABLE record ADD COLUMN options_version INTEGER;
        UPDATE record SET options_version=12 WHERE id=1;",
    )
    .unwrap();
    drop(db);
    assert_eq!(fixture.preview().counts["record"].unsupported, 1);
}

#[test]
fn wal_includes_uncheckpointed_commits_without_modifying_any_source() {
    let fixture = Fixture::new();
    let donor = Fixture::new();
    for (database, setup, insert) in [
        (
            STUDIO,
            "CREATE TABLE drafts(key TEXT,payload TEXT)",
            "INSERT INTO drafts VALUES ('editing-defaults','{\"engine\":\"hotclip\"}')",
        ),
        (
            RECORDER,
            "CREATE TABLE record(id INTEGER,platform TEXT,url TEXT)",
            "INSERT INTO record VALUES (1,'douyin','https://live.douyin.com/42')",
        ),
        (
            ARTICLE,
            "CREATE TABLE verified_article(platform TEXT,product_id TEXT,article_no TEXT,evidence TEXT,verified_at INTEGER)",
            "INSERT INTO verified_article VALUES ('douyin','42','K0','[{\"field\":\"货号\",\"value\":\"K0\",\"url\":\"https://www.douyin.com/\",\"path\":\"$.spec\"}]',1)",
        ),
    ] {
        let db = donor.connect(database);
        db.execute_batch(&format!("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; {setup}; PRAGMA wal_checkpoint(TRUNCATE); {insert};")).unwrap();
        fs::copy(donor.path().join(database), fixture.path().join(database)).unwrap();
        let wal = format!("{database}-wal");
        assert!(fs::copy(donor.path().join(&wal), fixture.path().join(wal)).unwrap() > 32);
    }
    let report = fixture.preview();
    assert_eq!(report.counts["drafts"].selectable, 1);
    assert_eq!(report.counts["record"].selectable, 1);
    assert_eq!(report.counts["verified_article"].selectable, 1);
    assert!(!fixture.path().join(format!("{STUDIO}-shm")).exists());
}

#[test]
fn reports_missing_directories_and_inventory_without_reading_contents() {
    let fixture = Fixture::new();
    for dir in [
        "models",
        "data/projects",
        "data/transcript-cache",
        "data/recorder/recording-sessions",
        "data/recorder/recording-metadata",
    ] {
        fs::create_dir_all(fixture.path().join(dir)).unwrap();
        fixture.write(&format!("{dir}/example.json"), SECRET.as_bytes());
    }
    let report = fixture.preview();
    assert!(report.missing_files.contains(&STUDIO.to_owned()));
    assert!(report.missing_files.contains(&"videos".to_owned()));
    assert_eq!(report.counts["models"].unsupported, 1);
    assert_eq!(report.counts["data/transcript-cache"].unsupported, 1);
    assert!(!serde_json::to_string(&report).unwrap().contains(SECRET));
}

#[test]
fn folds_sanitized_duplicates_and_quarantines_same_version_conflicts() {
    let fixture = Fixture::new();
    let db = fixture.connect(RECORDER);
    db.execute_batch(
        "CREATE TABLE record(id INTEGER,platform TEXT,url TEXT,options_version INTEGER);
        INSERT INTO record VALUES (1,'douyin','https://live.douyin.com/42?Cookie=x',2),
        (1,'douyin','https://live.douyin.com/42?Cookie=y',2),
        (2,'douyin','https://live.douyin.com/42',2),
        (2,'douyin','https://live.douyin.com/43',2),
        (3,'douyin','https://live.douyin.com/44',1),
        (3,'douyin','https://live.douyin.com/44',2);",
    )
    .unwrap();
    drop(db);
    let report = fixture.preview();
    assert_eq!(
        report.counts["record"],
        SourceCounts {
            selectable: 3,
            unsupported: 1,
            quarantined: 1,
            ..SourceCounts::default()
        }
    );
    assert!(
        !report
            .preview
            .records
            .iter()
            .any(|row| row.source_key == "2" && row.sanitized_payload.is_object())
    );
}

#[test]
fn import_replay_resume_selection_and_version_conflict() {
    let fixture = Fixture::new();
    let db = fixture.connect(RECORDER);
    db.execute_batch("CREATE TABLE record(id INTEGER,platform TEXT,url TEXT,options_version INTEGER);
        INSERT INTO record VALUES (1,'douyin','https://live.douyin.com/42',2),(2,'douyin','https://live.douyin.com/43',2);").unwrap();
    drop(db);
    let report = fixture.preview();
    let selected: Vec<u32> = report
        .preview
        .records
        .iter()
        .enumerate()
        .filter(|(_, r)| r.source_kind == "record" && r.sanitized_payload.is_object())
        .map(|(i, _)| i.try_into().unwrap())
        .collect();
    let [first, second] = selected[..] else {
        panic!("expected two records")
    };
    let plan = prepare_import(&report.preview, &[second, first, first]).unwrap();
    let mut committed = BTreeSet::new();
    let page = plan.batch(None, 1, &committed).unwrap();
    let cursor: ImportCursor =
        serde_json::from_str(&serde_json::to_string(&page.next.unwrap()).unwrap()).unwrap();
    let first_key = page.records[0].key.clone();
    // A retry before page commit yields exactly the same mapping.
    assert_eq!(
        plan.batch(None, 1, &committed).unwrap().records[0].key,
        first_key
    );
    committed.insert(first_key);
    let resume = plan.batch(Some(&cursor), 1, &committed).unwrap();
    assert!(resume.next.is_none());
    committed.insert(resume.records[0].key.clone());
    assert!(plan.batch(None, 25, &committed).unwrap().records.is_empty());
    let other = prepare_import(&report.preview, &[second]).unwrap();
    assert_eq!(
        other.batch(Some(&cursor), 1, &committed).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert!(prepare_import(&report.preview, &[u32::MAX]).is_err());
    let mut forged = report.preview.clone();
    forged.records[first as usize].sanitized_payload["status"] = json!("running");
    assert!(prepare_import(&forged, &[first]).is_err());
    let db = fixture.connect(RECORDER);
    db.execute_batch("UPDATE record SET url='https://live.douyin.com/99' WHERE id=1")
        .unwrap();
    drop(db);
    let changed = fixture.preview();
    let changed = prepare_import(&changed.preview, &[first]).unwrap();
    assert_eq!(
        changed.batch(None, 1, &committed).unwrap_err().code,
        ErrorCode::RequestConflict
    );
}

#[test]
fn submission_port_receives_only_valid_normalized_selection() {
    struct Service(AtomicBool);
    impl LegacyImportService for Service {
        fn submit_import(
            &self,
            id: &str,
            preview: &LegacyPreview,
            indices: &[u32],
        ) -> TaskResult<SubmissionReceipt> {
            self.0.store(true, Ordering::SeqCst);
            assert_eq!(id, "request");
            assert_eq!(preview.workspace_id, "fixture-workspace");
            assert_eq!(indices, [0]);
            Ok(SubmissionReceipt {
                task_id: "task-id".into(),
                state: TaskState::Queued,
                created: true,
            })
        }
    }
    let records = vec![record(
        "record",
        "1",
        "2",
        json!({"status":"paused"}),
        Vec::new(),
    )];
    let preview = LegacyPreview {
        workspace_id: "fixture-workspace".into(),
        snapshot_sha256: snapshot_hash("fixture-workspace", &records),
        records,
    };
    let service = Service(AtomicBool::new(false));
    assert!(submit_import(&service, "request", &preview, &[3]).is_err());
    assert!(!service.0.load(Ordering::SeqCst));
    assert_eq!(
        submit_import(&service, "request", &preview, &[0, 0])
            .unwrap()
            .task_id,
        "task-id"
    );
    assert!(service.0.load(Ordering::SeqCst));
}

#[test]
fn defers_hot_journal_and_corrupt_wal() {
    let fixture = Fixture::new();
    let db = fixture.connect(STUDIO);
    db.execute_batch("CREATE TABLE drafts(key TEXT,payload TEXT)")
        .unwrap();
    drop(db);
    let adapter = LegacyAdapter::new(Stopped);
    let journal = format!("{STUDIO}-journal");
    fixture.write(&journal, &[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
    let before = fixture.hashes();
    let error = adapter.preview(fixture.path()).unwrap_err();
    assert_eq!(error.code, ErrorCode::StorageBusy);
    assert!(error.retryable && error.message.contains("journal"));
    assert_eq!(fixture.hashes(), before);
    fixture.write(&journal, &[0; 32]);
    let wal = format!("{STUDIO}-wal");
    fixture.write(&wal, &[1; 32]);
    let before = fixture.hashes();
    let error = adapter.preview(fixture.path()).unwrap_err();
    assert!(error.retryable && error.message.contains("WAL"));
    assert_eq!(fixture.hashes(), before);
}

#[test]
fn detects_new_sidecar_and_blocks_new_writer_in_stop_window() {
    let fixture = Fixture::new();
    let db = fixture.connect(STUDIO);
    db.execute_batch("CREATE TABLE drafts(key TEXT,payload TEXT)")
        .unwrap();
    drop(db);
    let adapter = LegacyAdapter::new(Stopped);
    let before = fixture.hashes();
    let wal = format!("{STUDIO}-wal");
    let error = adapter
        .inspect(fixture.path(), || {
            let writer = OpenOptions::new()
                .write(true)
                .open(fixture.path().join(STUDIO));
            assert_eq!(writer.unwrap_err().raw_os_error(), Some(32));
            fixture.write(&wal, b"unplanned sidecar");
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::StorageBusy);
    assert!(error.message.contains("变化"));
    fs::remove_file(fixture.path().join(wal)).unwrap();
    assert_eq!(fixture.hashes(), before);
}

#[test]
fn defers_existing_writer_and_unconfirmed_stop() {
    struct Active;
    impl WorkspaceAccess for Active {
        type StopGuard = ();
        fn acquire_stopped(&self, _: &Path) -> TaskResult<(String, ())> {
            Err(error(ErrorCode::StorageBusy, "旧程序仍在写入", true))
        }
    }
    let fixture = Fixture::new();
    fixture.write(STUDIO, b"not read");
    let before = fixture.hashes();
    let writer = OpenOptions::new()
        .write(true)
        .open(fixture.path().join(STUDIO))
        .unwrap();
    assert_eq!(
        LegacyAdapter::new(Stopped)
            .preview(fixture.path())
            .unwrap_err()
            .code,
        ErrorCode::StorageBusy
    );
    drop(writer);
    assert_eq!(
        LegacyAdapter::new(Active)
            .preview(fixture.path())
            .unwrap_err()
            .message,
        "旧程序仍在写入"
    );
    assert_eq!(fixture.hashes(), before);
}

#[test]
fn rejects_reparse_target_before_opening_a_database() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    outside.write("rlive.db", b"must never be read");
    let link = fixture.path().join("data/junction");
    let target = outside.path();
    let status = Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "New-Item -ItemType Junction -Path $env:L4_TEST_LINK -Target $env:L4_TEST_TARGET | Out-Null"])
        .env("L4_TEST_LINK", &link).env("L4_TEST_TARGET", target).status().unwrap();
    assert!(status.success());
    let before = fixture.hashes();
    let outside_before = outside.hashes();
    let error = LegacyAdapter::new(Stopped).preview(&link).unwrap_err();
    assert!(error.message.contains("重解析点"));
    assert_eq!(fixture.hashes(), before);
    assert_eq!(outside.hashes(), outside_before);
    fs::remove_dir(link).unwrap();
}

#[test]
fn rejects_view_instead_of_physical_whitelist_table() {
    let fixture = Fixture::new();
    let db = fixture.connect(STUDIO);
    db.execute_batch(
        "CREATE TABLE settings(key TEXT,value TEXT);
        INSERT INTO settings VALUES ('rule-editor','{\"name\":\"hidden\"}');
        CREATE VIEW drafts AS SELECT key,value AS payload FROM settings;",
    )
    .unwrap();
    drop(db);
    let report = fixture.preview();
    assert_eq!(report.counts["drafts"].unsupported, 1);
    assert_eq!(report.counts["drafts"].selectable, 0);
}

#[test]
fn quarantines_divergent_rule_definition_for_same_pack_version() {
    let fixture = Fixture::new();
    let db = fixture.connect(STUDIO);
    db.execute_batch("CREATE TABLE rule_packs(id TEXT,version INTEGER,payload TEXT);
        CREATE TABLE rule_history(id INTEGER,pack_id TEXT,version INTEGER,payload TEXT,created_at TEXT);").unwrap();
    let stable = json!({"id":"pack-1","name":"规则","version":2,"rules":{"products":["西裤"]}});
    let changed = json!({"id":"pack-1","name":"规则","version":2,"rules":{"products":["夹克"]}});
    db.execute(
        "INSERT INTO rule_packs VALUES ('pack-1',2,?1)",
        [stable.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO rule_history VALUES (1,'pack-1',2,?1,?2)",
        params![changed.to_string(), TIME],
    )
    .unwrap();
    drop(db);
    let report = fixture.preview();
    assert_eq!(report.counts["rule_packs"].quarantined, 1);
    assert_eq!(report.counts["rule_history"].quarantined, 1);
}
