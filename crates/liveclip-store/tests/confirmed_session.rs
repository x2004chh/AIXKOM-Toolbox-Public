use liveclip_store::*;
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    sync::{Arc, Barrier},
    thread,
};

fn command(request_id: &str, expected_revision: u64) -> RevisionRequest {
    RevisionRequest {
        request_id: request_id.into(),
        expected_revision,
    }
}

fn recording_request(request_id: &str, session_id: &str, token_hash: &str) -> TaskSubmission {
    TaskSubmission {
        request_id: request_id.into(),
        input_version: 2,
        kind: TaskKind::Recording,
        max_attempts: 1,
        input: json!({"manual":{"session_id":session_id,"confirmation_hash":token_hash}}),
    }
}

#[test]
fn authorized_room_reservation_is_atomic_and_wal_contains_only_the_redacted_intent() {
    let root = tempfile::Builder::new()
        .prefix("手工 录制 并发 ")
        .tempdir()
        .unwrap();
    let store = LiveclipStore::open(root.path()).unwrap();
    let keep_wal = Connection::open(store.database_path()).unwrap();
    keep_wal
        .execute_batch("BEGIN; SELECT count(*) FROM live_monitor;")
        .unwrap();
    let room = store
        .mutate_room(
            &command("create", 0),
            &MonitorChange::Create(RoomSettings {
                provider: "direct-hls".into(),
                room_key: "fixture".into(),
                display_name: "房间".into(),
                source_ref: "not-authorized".into(),
                media_settings: json!({}),
                route_settings: json!([]),
            }),
            1000,
        )
        .unwrap();
    store
        .mutate_room(
            &command("armed", room.revision),
            &MonitorChange::SetArmed {
                room_id: room.room_id.clone(),
                armed: true,
            },
            1000,
        )
        .unwrap();
    let reference = "lc-source-00000000000000000000000000000001";
    let (grant, _) = store
        .change_source_authorization(
            &command("authorization", 0),
            &room.room_id,
            SourceGrantChange::Grant(SourceGrantMode::SessionOnly),
            reference,
            Some(("direct-hls", "fixture")),
            1000,
        )
        .unwrap();
    let revision = store.active_source_grant(reference).unwrap().room_revision;
    let first = recording_request("first", "manual-first", &"a".repeat(64));
    let second = recording_request("second", "manual-second", &"b".repeat(64));
    let barrier = Arc::new(Barrier::new(2));
    let results = thread::scope(|scope| {
        let submit = |request: &TaskSubmission| {
            barrier.wait();
            store.claim_authorized_confirmed_session(
                &BroadcastRegistration {
                    room_id: &room.room_id,
                    broadcast_id: request.input["manual"]["session_id"].as_str().unwrap(),
                    identity_source: "confirmed_session",
                    request,
                },
                reference,
                grant.revision,
                revision,
                1000,
            )
        };
        let requests = [&first, &second];
        let a = scope.spawn(move || submit(requests[0]));
        let b = scope.spawn(move || submit(requests[1]));
        [a.join().unwrap(), b.join().unwrap()]
    });
    let [a, b] = results;
    let (won, receipt) = match (a, b) {
        (Ok(receipt), Err(error)) => {
            assert_eq!(error.code, ErrorCode::StorageBusy);
            (&first, receipt)
        }
        (Err(error), Ok(receipt)) => {
            assert_eq!(error.code, ErrorCode::StorageBusy);
            (&second, receipt)
        }
        _ => panic!("exactly one manual claim must win"),
    };
    let stable = TaskSubmission {
        request_id: "provider".into(),
        input_version: 1,
        kind: TaskKind::Recording,
        max_attempts: 3,
        input: json!({}),
    };
    assert_eq!(
        store
            .claim_authorized_broadcast(
                &BroadcastRegistration {
                    room_id: &room.room_id,
                    broadcast_id: "provider-window",
                    identity_source: "provider_stable",
                    request: &stable,
                },
                reference,
                revision,
                1000
            )
            .unwrap_err()
            .code,
        ErrorCode::StorageBusy
    );
    let hash = won.input["manual"]["confirmation_hash"].as_str().unwrap();
    assert_eq!(
        store
            .confirmed_session_receipt(&room.room_id, &won.request_id, hash)
            .unwrap()
            .unwrap()
            .task_id,
        receipt.task_id
    );
    assert!(
        store
            .confirmed_session_receipt("alternate-room", &won.request_id, hash)
            .is_err()
    );
    let mut wal = store.database_path().as_os_str().to_owned();
    wal.push("-wal");
    let wal = fs::read(wal).unwrap();
    assert!(
        wal.windows(hash.len()).any(|part| part == hash.as_bytes()),
        "fixture must inspect the frame containing the redacted intent"
    );
    for marker in [
        "https://",
        "leaf.m3u8",
        "private-query-fixture",
        "private-anchor-fixture",
    ] {
        assert!(
            !wal.windows(marker.len())
                .any(|part| part == marker.as_bytes())
        );
    }
}
