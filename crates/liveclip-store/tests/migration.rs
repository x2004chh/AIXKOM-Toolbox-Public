use liveclip_store::{APPLICATION_ID, LiveclipStore, OpenError, SCHEMA_VERSION};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn fresh_database_has_complete_schema() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    assert_eq!(
        store.database_path(),
        root.path().join("liveclip-v2/liveclip.sqlite3")
    );

    let db = Connection::open(store.database_path()).unwrap();
    assert_eq!(pragma_integer(&db, "application_id"), APPLICATION_ID);
    assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
    let mode: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");

    let mut tables = db
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
        .unwrap();
    let names = tables
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        names,
        [
            "live_asr_window",
            "live_broadcast_queue",
            "live_dispatch",
            "live_event",
            "live_event_clock",
            "live_export",
            "live_export_item",
            "live_file_intent",
            "live_gap",
            "live_import_batch",
            "live_legacy_import_page",
            "live_legacy_map",
            "live_legacy_record",
            "live_local_media_import",
            "live_media",
            "live_media_reference",
            "live_media_reference_cleanup",
            "live_monitor",
            "live_project",
            "live_project_media",
            "live_recording",
            "live_review",
            "live_review_event",
            "live_rule_pack",
            "live_rule_version",
            "live_schema_migration",
            "live_source_authorization",
            "live_task",
            "live_transcript",
        ]
    );
    let initial_clock: (i64, i64) = db
        .query_row(
            "SELECT high_watermark, floor FROM live_event_clock WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(initial_clock, (0, 0));
    let fk_errors: i64 = db
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fk_errors, 0);
}

#[test]
fn reopen_preserves_generation_and_migration_history() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let first_generation = read_generation(&store);
    let reopened = LiveclipStore::open(root.path()).unwrap();

    assert_eq!(read_generation(&reopened), first_generation);
    assert_eq!(first_generation.len(), 32);
    let db = Connection::open(reopened.database_path()).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM live_schema_migration", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, SCHEMA_VERSION);
}

#[test]
fn refuses_unknown_newer_schema_without_downgrading() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    let newer = SCHEMA_VERSION + 1;
    db.pragma_update(None, "user_version", newer).unwrap();

    assert!(matches!(
        LiveclipStore::open(root.path()),
        Err(OpenError::UnsupportedVersion { found, supported: SCHEMA_VERSION }) if found == newer
    ));
    assert_eq!(pragma_integer(&db, "user_version"), newer);
}

#[test]
fn refuses_tampered_checksum_without_rewriting_history() {
    let root = tempdir().unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    let counterfeit = "0".repeat(64);
    db.execute(
        "UPDATE live_schema_migration SET sha256 = ?1 WHERE version = ?2",
        (&counterfeit, SCHEMA_VERSION),
    )
    .unwrap();

    assert!(matches!(
        LiveclipStore::open(root.path()),
        Err(OpenError::MigrationChecksumMismatch {
            version: SCHEMA_VERSION
        })
    ));
    let stored: String = db
        .query_row(
            "SELECT sha256 FROM live_schema_migration WHERE version = ?1",
            [SCHEMA_VERSION],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, counterfeit);
}

fn pragma_integer(db: &Connection, key: &str) -> i64 {
    db.pragma_query_value(None, key, |row| row.get(0)).unwrap()
}

fn read_generation(store: &LiveclipStore) -> String {
    let db = Connection::open(store.database_path()).unwrap();
    db.query_row(
        "SELECT database_generation FROM live_event_clock WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn upgrades_v1_rows_and_preserves_task_and_media_identity() {
    let root = tempdir().unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let path = private.join("liveclip.sqlite3");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../src/schema/0001_liveclip_initial.sql"))
        .unwrap();
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    db.execute(
        "INSERT INTO live_schema_migration VALUES(1,?1)",
        ["ad0fe4950068e438b2612f906a5f06dc845e4471a7ee8d12f84ffd64108ab3e0"],
    )
    .unwrap();
    let hash = "a".repeat(64);
    db.execute_batch(
        "INSERT INTO live_media(media_id,seal_state,external_readonly_ref) VALUES('legacy','partial','private-ref');
         INSERT INTO live_project VALUES('project','Original',1,1);
         INSERT INTO live_project_media(project_id,media_id,state) VALUES('project','legacy','linked');
         INSERT INTO live_transcript(transcript_id,media_id,kind,revision,source,state,input_json,segments_json)
             VALUES('text','legacy','raw',0,'srt','complete','{}','[]');
         INSERT INTO live_rule_pack VALUES('pack','Rules',1);",
    ).unwrap();
    db.execute("INSERT INTO live_rule_version(rule_version_id,pack_id,version,canonical_json,content_sha256,source,created_at_ms)
        VALUES('rule','pack',1,'{}',?1,'fixture',1)", [&hash]).unwrap();
    db.execute("INSERT INTO live_task(task_id,request_id,parameters_sha256,kind,priority,state,input_json,input_version,
            max_attempts,created_at_ms,updated_at_ms)
        VALUES('source','source',?1,'rules',50,'succeeded','{}',1,1,1,1),
              ('command','command',?1,'rules',50,'succeeded',
               '{\"operation\":\"review_create\",\"payload\":{\"task_id\":\"source\"}}',1,1,1,1)", [&hash]).unwrap();
    db.execute(
        "UPDATE live_task SET checkpoint_json=?1 WHERE task_id='command'",
        [r#"{"version":1,"position":{"review_id":"review"}}"#],
    )
    .unwrap();
    db.execute(
        "INSERT INTO live_review VALUES('review','project','legacy','text','rule',1,1,'draft')",
        [],
    )
    .unwrap();
    let generation: String = db
        .query_row(
            "SELECT database_generation FROM live_event_clock",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(db);

    for _ in 0..2 {
        let store = LiveclipStore::open(root.path()).unwrap();
        assert_eq!(read_generation(&store), generation);
        let metadata = store.media_metadata("legacy").unwrap();
        assert_eq!(metadata.revision, 1);
        assert!(metadata.display_name.is_empty() && metadata.product_marks.is_empty());
        assert_eq!(
            store.open_project("project").unwrap().display_name,
            "Original"
        );
        let db = Connection::open(&path).unwrap();
        assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
        let sources: (String, String) = db.query_row(
            "SELECT source_task_id,external_readonly_ref FROM live_review JOIN live_media USING(media_id)",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(sources, ("source".into(), "private-ref".into()));
    }
}

#[test]
fn upgrades_v2_and_leaves_legacy_evidence_explicitly_unknown() {
    let root = tempdir().unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let db = Connection::open(private.join("liveclip.sqlite3")).unwrap();
    db.execute_batch(include_str!("../src/schema/0001_liveclip_initial.sql"))
        .unwrap();
    db.execute_batch(include_str!(
        "../src/schema/0002_liveclip_page_metadata.sql"
    ))
    .unwrap();
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    db.execute_batch(
        "INSERT INTO live_schema_migration VALUES
          (1,'ad0fe4950068e438b2612f906a5f06dc845e4471a7ee8d12f84ffd64108ab3e0'),
          (2,'b077f5829e7c50ab1000750a34d3c5b2e225423af8ddbbb417df6ead92f9efc3');
         INSERT INTO live_media(media_id,seal_state,external_readonly_ref,first_pts,timebase_num,timebase_den)
            VALUES('legacy','partial','private-ref',45,1,90000);
         INSERT INTO live_transcript(transcript_id,media_id,kind,revision,source,state,input_json,segments_json)
            VALUES('legacy-srt','legacy','raw',0,'srt','complete','{}','[]');",
    ).unwrap();
    drop(db);
    for _ in 0..2 {
        let store = LiveclipStore::open(root.path()).unwrap();
        let db = Connection::open(store.database_path()).unwrap();
        assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
        assert_eq!(store.media_container_origin("legacy").unwrap(), None);
        let offset: Option<i64> = db
            .query_row(
                "SELECT media_offset_ms FROM live_transcript WHERE transcript_id='legacy-srt'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(offset, None);
        let versions: u64 = db
            .query_row("SELECT count(*) FROM live_schema_migration", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(versions, SCHEMA_VERSION as u64);
    }
}

#[test]
fn upgrades_v3_in_place_and_reopens_without_reapplying_execution_columns() {
    let root = tempdir().unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let db = Connection::open(private.join("liveclip.sqlite3")).unwrap();
    for sql in [
        include_str!("../src/schema/0001_liveclip_initial.sql"),
        include_str!("../src/schema/0002_liveclip_page_metadata.sql"),
        include_str!("../src/schema/0003_liveclip_export_evidence.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 3).unwrap();
    db.execute_batch(
        "INSERT INTO live_schema_migration VALUES
          (1,'ad0fe4950068e438b2612f906a5f06dc845e4471a7ee8d12f84ffd64108ab3e0'),
          (2,'b077f5829e7c50ab1000750a34d3c5b2e225423af8ddbbb417df6ead92f9efc3'),
          (3,'cb95a125f61aff54bb40ac27d1e772a0b78cbb5617106b5ace9e74729d538f3b');
         INSERT INTO live_media(media_id,seal_state,external_readonly_ref,container_origin_json)
            VALUES('v3-media','partial','private-ref',
            '{\"stream_index\":0,\"pts\":1,\"numerator\":1,\"denominator\":90000}');",
    )
    .unwrap();
    let generation: String = db
        .query_row(
            "SELECT database_generation FROM live_event_clock",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(db);
    for _ in 0..2 {
        let store = LiveclipStore::open(root.path()).unwrap();
        assert_eq!(read_generation(&store), generation);
        assert_eq!(
            store
                .media_container_origin("v3-media")
                .unwrap()
                .unwrap()
                .pts,
            1
        );
        let db = Connection::open(store.database_path()).unwrap();
        assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
        let columns: (u64, u64) = db.query_row(
            "SELECT (SELECT count(*) FROM pragma_table_info('live_export') WHERE name='scratch_json'),
                    (SELECT count(*) FROM pragma_table_info('live_file_intent') WHERE name='export_identity_required')",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(columns, (1, 1));
    }
}

#[test]
fn v2_approved_hash_and_primary_only_projection_survive_upgrade() {
    use liveclip_store::{ExportSubmission, RevisionRequest};
    use sha2::{Digest, Sha256};

    let root = tempdir().unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let db = Connection::open(private.join("liveclip.sqlite3")).unwrap();
    db.execute_batch(include_str!("../src/schema/0001_liveclip_initial.sql"))
        .unwrap();
    db.execute_batch(include_str!(
        "../src/schema/0002_liveclip_page_metadata.sql"
    ))
    .unwrap();
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    db.execute_batch(
        "INSERT INTO live_schema_migration VALUES
          (1,'ad0fe4950068e438b2612f906a5f06dc845e4471a7ee8d12f84ffd64108ab3e0'),
          (2,'b077f5829e7c50ab1000750a34d3c5b2e225423af8ddbbb417df6ead92f9efc3');
         INSERT INTO live_project(project_id,display_name,revision,updated_at_ms) VALUES('project','Fixture',1,1);
         INSERT INTO live_rule_pack VALUES('pack','Rules',1);
         INSERT INTO live_rule_version(rule_version_id,pack_id,version,canonical_json,content_sha256,source,created_at_ms)
            VALUES('rule','pack',1,'{}',printf('%064d',0),'fixture',1);",
    ).unwrap();
    let hash = "a".repeat(64);
    for (media, caption) in [("main", "main-srt"), ("extra", "extra-srt")] {
        db.execute(
            "INSERT INTO live_media(media_id,seal_state,external_readonly_ref,content_sha256,file_bytes,duration_ms,streams_json,sealed_at_ms)
             VALUES(?1,'sealed',?1,?2,1,4000,'[]',1)", (media,&hash),
        ).unwrap();
        db.execute("INSERT INTO live_project_media(project_id,media_id,state) VALUES('project',?1,'linked')", [media]).unwrap();
        db.execute(
            "INSERT INTO live_transcript(transcript_id,media_id,kind,revision,source,state,input_json,segments_json)
             VALUES(?1,?2,'raw',0,'srt','complete','{}','[]')", (caption,media),
        ).unwrap();
    }
    db.execute(
        "INSERT INTO live_review(review_id,project_id,media_id,transcript_id,rule_version_id,revision,plan_version,state)
         VALUES('review','project','main','main-srt','rule',2,1,'approved')", [],
    ).unwrap();
    // A legacy settings payload could contain arbitrary user keys. Only v2 hashes signify a frozen map.
    let mut plan = serde_json::json!({
        "version":1, "settings":{"transcript_ids":{"extra":"extra-srt"}},
        "segments":[
            {"media_id":"main","media_sha256":hash,"source":{"start_ms":0,"end_ms":1000}},
            {"media_id":"extra","media_sha256":hash,"source":{"start_ms":0,"end_ms":1000}}
        ],
    });
    plan.sort_all_objects();
    let plan = serde_json::to_string(&plan).unwrap();
    let digest = format!("{:x}", Sha256::digest(plan.as_bytes()));
    db.execute(
        "INSERT INTO live_review_event(review_id,revision,plan_version,plan_sha256,plan_json,transcript_id,
              rule_version_id,action,operator_id,decided_at_ms,evidence_json,reason)
         VALUES('review',2,1,?1,?2,'main-srt','rule','approved','operator',1,'[]','')", (&digest,&plan),
    ).unwrap();
    drop(db);
    let store = LiveclipStore::open(root.path()).unwrap();
    assert_eq!(
        store.approved_plan("review", 2).unwrap().plan_sha256,
        digest
    );
    assert!(
        store
            .approved_transcript_ids("review", 2)
            .unwrap()
            .is_none()
    );
    store
        .submit_export(
            &RevisionRequest {
                request_id: "export".into(),
                expected_revision: 2,
            },
            &ExportSubmission {
                review_id: "review".into(),
                review_revision: 2,
                destination_key: "output".into(),
            },
            1,
        )
        .unwrap();
    let claim = store.claim("worker", 2, 100).unwrap().unwrap();
    let frozen = store
        .frozen_export_snapshot(&claim.lease.identity, "project", 2)
        .unwrap();
    assert_eq!(frozen.approved.plan_sha256, digest);
    assert!(frozen.transcript_ids.is_none());
    assert_eq!(frozen.primary_media_id, "main");
    for medium in frozen.media {
        assert_eq!(medium.transcript.is_some(), medium.media.media_id == "main");
    }
}

#[test]
fn upgrades_v4_confirmed_import_without_changing_its_selection() {
    let root = tempfile::Builder::new()
        .prefix("\u{8fc1}\u{79fb} \u{79c1}\u{5e93} ")
        .tempdir()
        .unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let path = private.join("liveclip.sqlite3");
    let db = Connection::open(&path).unwrap();
    for (index, sql) in [
        include_str!("../src/schema/0001_liveclip_initial.sql"),
        include_str!("../src/schema/0002_liveclip_page_metadata.sql"),
        include_str!("../src/schema/0003_liveclip_export_evidence.sql"),
        include_str!("../src/schema/0004_liveclip_export_execution.sql"),
    ]
    .into_iter()
    .enumerate()
    {
        use sha2::{Digest, Sha256};
        let sql = sql.replace("\r\n", "\n");
        db.execute_batch(&sql).unwrap();
        db.execute(
            "INSERT INTO live_schema_migration VALUES (?1,?2)",
            (index + 1, format!("{:x}", Sha256::digest(sql.as_bytes()))),
        )
        .unwrap();
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 4).unwrap();
    let hash = "a".repeat(64);
    db.execute(
        "INSERT INTO live_task(task_id,request_id,parameters_sha256,kind,priority,state,input_json,
         input_version,max_attempts,created_at_ms,updated_at_ms)
         VALUES('queued','request',?1,'import',60,'queued','{}',1,1,1,1)",
        [&hash],
    )
    .unwrap();
    db.execute(
        "INSERT INTO live_import_batch VALUES('batch','queued','workspace',?1,'confirmed',1)",
        [&hash],
    )
    .unwrap();
    drop(db);
    for _ in 0..2 {
        let store = LiveclipStore::open(root.path()).unwrap();
        let progress = store.legacy_import_progress("queued").unwrap();
        assert_eq!(progress.batch.batch_id, "batch");
        assert_eq!(progress.batch.snapshot_sha256, hash);
        assert_eq!(progress.batch.state, "confirmed");
        assert_eq!(
            (
                progress.next_record,
                progress.unresolved,
                progress.conflicts
            ),
            (0, 0, 0)
        );
    }
}

#[test]
fn upgrades_v5_with_unknown_capture_projection() {
    let root = tempfile::Builder::new()
        .prefix("\u{8fc1}\u{79fb} \u{79c1}\u{5e93} ")
        .tempdir()
        .unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let path = private.join("liveclip.sqlite3");
    let db = Connection::open(&path).unwrap();
    for (index, sql) in [
        include_str!("../src/schema/0001_liveclip_initial.sql"),
        include_str!("../src/schema/0002_liveclip_page_metadata.sql"),
        include_str!("../src/schema/0003_liveclip_export_evidence.sql"),
        include_str!("../src/schema/0004_liveclip_export_execution.sql"),
        include_str!("../src/schema/0005_liveclip_legacy_import.sql"),
    ]
    .into_iter()
    .enumerate()
    {
        use sha2::{Digest, Sha256};
        let sql = sql.replace("\r\n", "\n");
        db.execute_batch(&sql).unwrap();
        db.execute(
            "INSERT INTO live_schema_migration VALUES (?1,?2)",
            (index + 1, format!("{:x}", Sha256::digest(sql.as_bytes()))),
        )
        .unwrap();
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 5).unwrap();
    db.execute(
        "INSERT INTO live_media(media_id,seal_state,managed_relative_path) VALUES('legacy','partial','legacy.ts')",
        [],
    )
    .unwrap();
    drop(db);
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
    let projection: Option<String> = db
        .query_row(
            "SELECT capture_projection_json FROM live_media WHERE media_id='legacy'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(projection, None);
}

#[test]
fn upgrades_v6_without_rewriting_existing_media_or_migration_history() {
    use sha2::{Digest, Sha256};

    let root = tempfile::Builder::new()
        .prefix("素材 迁移 ")
        .tempdir()
        .unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let path = private.join("liveclip.sqlite3");
    let db = Connection::open(&path).unwrap();
    let mut old_history = Vec::new();
    for (index, sql) in [
        include_str!("../src/schema/0001_liveclip_initial.sql"),
        include_str!("../src/schema/0002_liveclip_page_metadata.sql"),
        include_str!("../src/schema/0003_liveclip_export_evidence.sql"),
        include_str!("../src/schema/0004_liveclip_export_execution.sql"),
        include_str!("../src/schema/0005_liveclip_legacy_import.sql"),
        include_str!("../src/schema/0006_liveclip_capture_projection.sql"),
    ]
    .into_iter()
    .enumerate()
    {
        let sql = sql.replace("\r\n", "\n");
        let hash = format!("{:x}", Sha256::digest(sql.as_bytes()));
        db.execute_batch(&sql).unwrap();
        db.execute(
            "INSERT INTO live_schema_migration VALUES (?1,?2)",
            (index + 1, &hash),
        )
        .unwrap();
        old_history.push(hash);
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 6).unwrap();
    db.execute(
        "INSERT INTO live_media(media_id,seal_state,managed_relative_path,display_name)
         VALUES('old','partial','recordings/old/file.ts','历史片段')",
        [],
    )
    .unwrap();
    drop(db);
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
    let mut stmt = db
        .prepare("SELECT sha256 FROM live_schema_migration WHERE version<=6 ORDER BY version")
        .unwrap();
    let history = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(history, old_history);
    assert_eq!(
        store.media_metadata("old").unwrap().display_name,
        "历史片段"
    );
    let empty: (u32, u32) = db
        .query_row(
            "SELECT (SELECT count(*) FROM live_media_reference),
        (SELECT count(*) FROM live_local_media_import)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(empty, (0, 0));
}

#[test]
fn upgrades_v7_without_rewriting_existing_media_or_migration_history() {
    use sha2::{Digest, Sha256};

    let root = tempfile::Builder::new()
        .prefix("素材 迁移 ")
        .tempdir()
        .unwrap();
    let private = root.path().join("liveclip-v2");
    std::fs::create_dir(&private).unwrap();
    let path = private.join("liveclip.sqlite3");
    let db = Connection::open(&path).unwrap();
    let mut old_history = Vec::new();
    for (index, sql) in [
        include_str!("../src/schema/0001_liveclip_initial.sql"),
        include_str!("../src/schema/0002_liveclip_page_metadata.sql"),
        include_str!("../src/schema/0003_liveclip_export_evidence.sql"),
        include_str!("../src/schema/0004_liveclip_export_execution.sql"),
        include_str!("../src/schema/0005_liveclip_legacy_import.sql"),
        include_str!("../src/schema/0006_liveclip_capture_projection.sql"),
        include_str!("../src/schema/0007_liveclip_host_media.sql"),
    ]
    .into_iter()
    .enumerate()
    {
        let sql = sql.replace("\r\n", "\n");
        let hash = format!("{:x}", Sha256::digest(sql.as_bytes()));
        db.execute_batch(&sql).unwrap();
        db.execute(
            "INSERT INTO live_schema_migration VALUES (?1,?2)",
            (index + 1, &hash),
        )
        .unwrap();
        old_history.push(hash);
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    db.pragma_update(None, "user_version", 7).unwrap();
    db.execute(
        "INSERT INTO live_media(media_id,seal_state,managed_relative_path,display_name)
         VALUES('old','partial','recordings/old/file.ts','历史片段')",
        [],
    )
    .unwrap();
    let reference = "lc-media-00000000000000000000000000000001";
    db.execute(
        "INSERT INTO live_media_reference(reference,purpose,object_key,sha256,file_bytes,display_name,expires_at_ms)
        VALUES(?1,'local_import',?2,?2,1,'旧副本',5000)",
        (reference, "a".repeat(64)),
    )
    .unwrap();
    drop(db);
    let store = LiveclipStore::open(root.path()).unwrap();
    let db = Connection::open(store.database_path()).unwrap();
    assert_eq!(pragma_integer(&db, "user_version"), SCHEMA_VERSION);
    let mut stmt = db
        .prepare("SELECT sha256 FROM live_schema_migration WHERE version<=7 ORDER BY version")
        .unwrap();
    let history = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(history, old_history);
    assert_eq!(
        store.media_metadata("old").unwrap().display_name,
        "历史片段"
    );
    let empty: (u32, u32) = db
        .query_row(
            "SELECT (SELECT count(*) FROM live_media_reference),
        (SELECT count(*) FROM live_local_media_import)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(empty, (1, 0));
    assert_eq!(
        store.due_media_expiries(5000, 8).unwrap()[0].reference,
        reference
    );
    assert!(store.source_authorizations().unwrap().is_empty());
}
