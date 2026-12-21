use super::*;
use liveclip_service::{
    Clock, EventWake, LiveclipStore, TaskSubmission, WriteScope, WriterGuard, WriterOwnershipPort,
};
use std::sync::Arc;

struct TestPorts;
impl Clock for TestPorts {
    fn now_ms(&self) -> i64 {
        1000
    }
}
impl EventWake for TestPorts {
    fn wake(&self) {}
}
impl WriterOwnershipPort for TestPorts {
    fn acquire(&self, _: &WriteScope) -> TaskResult<Box<dyn WriterGuard>> {
        Err(fault(ErrorCode::WriterUnverified))
    }
}

#[test]
fn registry_matches_the_integration_fragment() {
    let fragment = include_str!("../../../migration/l10b-6/README.md")
        .split("<!-- methods:start -->")
        .nth(1)
        .unwrap()
        .split("<!-- methods:end -->")
        .next()
        .unwrap()
        .trim()
        .strip_prefix("```json")
        .unwrap()
        .trim()
        .strip_suffix("```")
        .unwrap();
    let methods: Vec<Value> = serde_json::from_str(fragment).unwrap();
    assert_eq!(methods.len(), METHODS.len());
    for (row, &(name, arity)) in methods.iter().zip(METHODS) {
        assert_eq!(row["name"], name);
        assert_eq!(row["owner_task"], "L10b");
        assert_eq!(row["required_args"], arity);
        assert_eq!(row["params"].as_array().unwrap().len(), arity);
    }
}

#[test]
fn sqlite_reads_validate_arity_and_filter_with_exclusive_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let unavailable = serde_json::to_value(host::status(None, dir.path())).unwrap();
    assert_eq!(unavailable["data"]["available"], false);
    assert!(unavailable["data"]["active_recordings"].is_null());
    assert!(unavailable["data"]["active_tasks"].is_null());
    assert!(host::close_progress(None).unwrap().is_none());
    let store = LiveclipStore::open(dir.path()).unwrap();
    let service = LiveclipService::new(
        store,
        Arc::new(TestPorts),
        Arc::new(TestPorts),
        Arc::new(TestPorts),
    );
    for (id, kind) in [
        ("first", "rules"),
        ("second", "rules"),
        ("third", "transcribe"),
    ] {
        let request: TaskSubmission = serde_json::from_value(json!({
            "request_id": id, "kind": kind, "input_version": 1,
            "input": {"sentinel": "private-input"}, "max_attempts": 3
        }))
        .unwrap();
        service.submit(&request).unwrap();
    }
    let source = serde_json::to_value(call(&service, "liveclip_source_capabilities", &[])).unwrap();
    assert_eq!(source["data"][0]["code"], SOURCE_PROVIDER_MISSING);
    let observe =
        serde_json::to_value(call(&service, "liveclip_observe_room", &[json!("room-1")])).unwrap();
    assert_eq!(observe["diagnostic"]["code"], SOURCE_PROVIDER_MISSING);
    let forged = serde_json::to_value(call(
        &service,
        "liveclip_start_recording",
        &[
            json!("room-1"),
            json!("intent-1"),
            json!({"observation_ref": "fake", "confirmed": true}),
        ],
    ))
    .unwrap();
    assert_eq!(forged["diagnostic"]["code"], SOURCE_PROVIDER_MISSING);
    assert_eq!(
        wire(json!({"source_ref": "internal-key"})).unwrap()["source_ref"],
        ""
    );
    let filter = json!({"kind":"rules","state":"queued","limit":1});
    let read = |cursor| {
        serde_json::to_value(call(&service, "liveclip_tasks", &[filter.clone(), cursor])).unwrap()
    };
    let first = read(Value::Null);
    let first_id = first["data"]["items"][0]["task_id"].as_str().unwrap();
    assert_eq!(first["data"]["next_after"], first_id);
    let second = read(json!(first_id));
    assert!(second["data"]["items"][0]["task_id"].as_str().unwrap() > first_id);
    assert!(second["data"]["next_after"].is_null());
    assert!(!first.to_string().contains("private-input"));
    let invalid = serde_json::to_value(call(&service, "liveclip_tasks", &[filter])).unwrap();
    assert_eq!(invalid["code"], "invalid_args");

    let command = json!({"request_id":"cancel-once", "expected_revision": first["data"]["items"][0]["revision"]});
    let cancel = |task_id| {
        serde_json::to_value(call(
            &service,
            "liveclip_cancel_checked",
            &[command.clone(), json!(task_id)],
        ))
        .unwrap()
    };
    let receipt = cancel(first_id);
    assert_eq!(receipt["ok"], true);
    assert_eq!(cancel(first_id), receipt);
    assert_eq!(
        cancel(second["data"]["items"][0]["task_id"].as_str().unwrap())["diagnostic"]["code"],
        "request_conflict"
    );
}

#[test]
fn errors_and_successes_strip_private_execution_fields() {
    let error = TaskError {
        code: ErrorCode::SourceRateLimited,
        message: "Bearer secret https://example.test/private C:/staging/work".into(),
        retryable: true,
        retry_at_ms: Some(1234),
    };
    let wire_error = serde_json::to_value(failure(error.clone())).unwrap();
    assert_eq!(wire_error["code"], "busy");
    assert_eq!(
        wire_error["diagnostic"],
        json!({
            "code": "source_rate_limited", "retryable": true, "retry_at_ms": 1234
        })
    );
    assert!(!wire_error.to_string().contains("secret"));
    assert_eq!(
        wire(json!({
            "checkpoint": "private", "owner_id": "worker", "first_pts": 9_007_199_254_740_993_i64,
            "error": error,
        }))
        .unwrap(),
        json!({
            "first_pts": "9007199254740993",
            "error": {"code": "source_rate_limited", "retryable": true, "retry_at_ms": 1234}
        })
    );
}

#[test]
fn new_review_settings_accept_only_supported_output() {
    for settings in [
        json!({}),
        json!({"aspect":"9:16","subtitles":"srt"}),
        json!({"aspect":"original"}),
    ] {
        check_plan(&settings).unwrap();
    }
    for settings in [
        json!({"aspect":"16:9"}),
        json!({"subtitles":"basic"}),
        json!({"burn_in":true}),
        Value::Null,
    ] {
        assert_eq!(
            check_plan(&settings).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
}

impl liveclip_service::MediaReferencePort for TestPorts {
    fn resolve_readonly(&self, _: &str) -> TaskResult<std::path::PathBuf> {
        Err(fault(ErrorCode::CapabilityUnavailable))
    }
}

impl liveclip_service::ExportDirectoryPort for TestPorts {
    fn allocate_staging(&self, _: &str, _: &str) -> TaskResult<(String, std::path::PathBuf)> {
        Err(fault(ErrorCode::CapabilityUnavailable))
    }
    fn verify_staging(
        &self,
        _: &str,
        _: &[liveclip_service::CheckedExportItem],
    ) -> TaskResult<liveclip_service::FileFingerprint> {
        Err(fault(ErrorCode::CapabilityUnavailable))
    }
    fn final_fingerprint(
        &self,
        _: &liveclip_service::ExportPublication,
    ) -> TaskResult<Option<liveclip_service::FileFingerprint>> {
        Err(fault(ErrorCode::CapabilityUnavailable))
    }
    fn publish_no_replace(&self, _: &liveclip_service::ExportPublication) -> TaskResult<()> {
        Err(fault(ErrorCode::CapabilityUnavailable))
    }
}

#[test]
fn missing_speech_resources_leave_history_and_subtitle_import_available() {
    use crate::liveclip_host::{HostPorts, LiveclipHost, resources::ResourceManifest};
    let data = tempfile::tempdir().unwrap();
    let install = tempfile::tempdir().unwrap();
    let launcher = LiveclipHost::new(
        data.path().into(),
        install.path().into(),
        ResourceManifest::default(),
        |_, _, _| {
            Ok(HostPorts {
                clock: Arc::new(TestPorts),
                wake: Arc::new(TestPorts),
                ownership: Arc::new(TestPorts),
                export_directories: Arc::new(TestPorts),
                media_references: Arc::new(TestPorts),
                capture_recovery: None,
            })
        },
    );
    let instance = launcher.enter().unwrap();
    let capability = host::capability(&instance);
    assert_eq!(capability["mode"], "builtin");
    assert_eq!(capability["ui_contract"], 1);
    for feature in [
        "tasks",
        "subtitle_import",
        "export_read",
        "review_details",
        "project_work",
    ] {
        assert_eq!(capability["features"][feature]["state"], "available");
    }
    assert_eq!(capability["features"]["speech"]["state"], "unavailable");
    assert_eq!(
        capability["features"]["speech"]["code"],
        "liveclip_resource_pin_unavailable"
    );
    assert_eq!(capability["features"]["gap_projection"]["state"], "limited");
}

#[test]
fn transcription_freeze_rejects_internal_fields_and_replays_generation() {
    let request = json!({
        "request_id": "speech-intent", "kind": "transcribe", "input_version": 1, "max_attempts": 3,
        "input": {"media_id": "m", "model_id": "whisper-cpu", "language": "zh", "force": true},
    });
    let frozen = host::freeze_speech(&request).unwrap();
    assert_eq!(frozen.input["media_id"], "m");
    assert!(
        frozen.input["force_generation"]
            .as_u64()
            .is_some_and(|value| value > 0)
    );
    assert!(frozen.input.get("model_id").is_none());
    assert_eq!(host::freeze_speech(&request).unwrap(), frozen);
    let mut invalid = request.clone();
    invalid["input"]["fence"] = json!("private");
    assert_eq!(
        host::freeze_speech(&invalid).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    invalid = request;
    invalid["input"]["media_id"] = json!("C:/private.mp4");
    assert_eq!(
        host::freeze_speech(&invalid).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn asr_range_reason_survives_error_redaction() {
    let error = TaskError {
        message: "asr_range_unproven".into(),
        ..fault(ErrorCode::InsufficientEvidence)
    };
    let reply = serde_json::to_value(failure(error.clone())).unwrap();
    assert_eq!(reply["diagnostic"]["code"], "asr_range_unproven");
    let task = wire(json!({"error": error})).unwrap();
    assert_eq!(task["error"]["code"], "asr_range_unproven");
    assert!(task["error"].get("message").is_none());
}

#[test]
fn recording_projection_preserves_frozen_route_and_unknown_quality() {
    let mut view = json!({"recording_id":"r"});
    project_association(&mut view, None).unwrap();
    assert!(view["task_revision"].is_null());
    assert!(view["route_dispatch_available"].is_null());
    let association = liveclip_service::RecordingAssociation {
        recording_id: "r".into(),
        task_id: "t".into(),
        task_revision: 4,
        frozen_config_version: 2,
        route: vec![liveclip_service::RecordingRoute {
            lane: "rules".into(),
            rule_version_id: Some("rule-v3".into()),
        }],
        route_dispatch_available: true,
        actual_quality: None,
    };
    project_association(&mut view, Some(&association)).unwrap();
    assert_eq!(view["task_id"], "t");
    assert_eq!(view["route"][0]["rule_version_id"], "rule-v3");
    assert_eq!(view["route_dispatch_available"], true);
    assert!(view["actual_quality"].is_null());
}

#[test]
fn ai_submission_pins_model_and_disallows_credentials_inside_jobs() {
    let mut task = json!({"request_id":"aijob","kind":"rules","input_version":1,"max_attempts":1,
        "input":{"media_id":"m","transcript_id":"t","rule_version_id":"r","transcript_revision":0,
        "ai_mode":"review","ai_remote_confirmed":false,"ai_instructions":"保留版型细节"}});
    assert!(validate_submission(&task).is_err());
    task["input"]["ai_config_id"] = json!("a".repeat(64));
    validate_submission(&task).unwrap();
    task["input"]["api_key"] = json!("placeholder");
    assert!(validate_submission(&task).is_err());
    let mut raw = json!({"error":{"message":"arbitrary detail","code":"invalid_input"}});
    project(&mut raw);
    assert!(raw["error"].get("message").is_none());
}
