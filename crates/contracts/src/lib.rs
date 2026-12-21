//! Wire contracts shared between the Tauri shell and migration crates.

mod reply;
mod shutdown;

pub use reply::{BridgeErrorCode, BridgeReply, public_reason, public_reason_with_fallback};
pub use shutdown::{ShutdownCoordinator, ShutdownStatus};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BridgeRequest {
    pub method: String,
    /// Positional Python-compatible arguments; omit trailing optional arguments.
    pub args: Vec<Value>,
    /// Created by the caller for tracing and future deduplication. The invoke promise
    /// correlates the immediate response. Never put a secret in this field.
    pub request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStatus {
    NotMigrated,
    Transitional,
    Migrated,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MethodSpec {
    pub name: String,
    pub params: Vec<String>,
    pub required_args: usize,
    pub domain: String,
    pub status: MigrationStatus,
    pub owner_task: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_on: Vec<String>,
}

pub fn load_methods() -> serde_json::Result<Vec<MethodSpec>> {
    let mut methods: Vec<MethodSpec> = serde_json::from_str(include_str!("../methods.json"))?;
    methods.extend(serde_json::from_str::<Vec<MethodSpec>>(include_str!(
        "../rust_methods.json"
    ))?);
    Ok(methods)
}

/// Session-wide monotonically increasing sequence, starting at 1. Zero is the
/// initial cursor. Producers stay within JavaScript's safe integer range.
pub type EventCursor = u64;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskEvent {
    pub job_id: String,
    pub sequence: EventCursor,
    pub kind: String,
    pub payload: Value,
    /// UTC Unix epoch milliseconds.
    pub ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventSnapshot {
    /// Cursor up to which this snapshot is complete. Resume from this value.
    pub cursor: EventCursor,
    /// Events whose sequence is strictly greater than the requested cursor, in order.
    pub events: Vec<TaskEvent>,
}

pub trait EventSource {
    type Error;

    /// A missing cursor starts at the beginning. An expired or future cursor must
    /// return an error rather than silently skip events.
    fn snapshot(&self, cursor: Option<EventCursor>) -> Result<EventSnapshot, Self::Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashSet;
    #[test]
    fn original_signatures_match_automatic_appapi_extraction() {
        let python = std::env::var_os("RUST_ANYTHING_PYTHON").expect("fixture Python required");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output=std::process::Command::new(python).current_dir(root).args(["-B","-X","utf8","-c","import runpy,pathlib; m=runpy.run_path('migration/r02/extract_methods.py'); print(m['render'](pathlib.Path('source/desktop.py').read_text(encoding='utf-8-sig')),end='')"]).output().unwrap();
        assert!(output.status.success());
        let generated: Vec<MethodSpec> = serde_json::from_slice(&output.stdout).unwrap();
        let registered: Vec<MethodSpec> =
            serde_json::from_str(include_str!("../methods.json")).unwrap();
        assert_eq!(generated.len(), registered.len());
        for (a, b) in generated.iter().zip(&registered) {
            assert_eq!(
                (
                    &a.name,
                    &a.params,
                    a.required_args,
                    &a.domain,
                    &a.owner_task
                ),
                (
                    &b.name,
                    &b.params,
                    b.required_args,
                    &b.domain,
                    &b.owner_task
                )
            );
        }
    }

    #[test]
    fn manifest_loads_with_unique_method_names_and_valid_signatures() {
        let methods = load_methods().unwrap();
        let expected = [
            include_str!("../methods.json"),
            include_str!("../rust_methods.json"),
        ]
        .into_iter()
        .flat_map(|source| serde_json::from_str::<Vec<Value>>(source).unwrap());
        let tasks: Vec<Value> =
            serde_json::from_str(include_str!("../../../migration/task_ids.json")).unwrap();
        let owners: HashSet<_> = tasks
            .iter()
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        let mut names = HashSet::new();
        assert!(methods.iter().all(|method| names.insert(&method.name)
            && method.required_args <= method.params.len()
            && owners.contains(method.owner_task.as_str())));
        assert!(
            methods
                .iter()
                .map(|method| {
                    (
                        json!(method.name),
                        json!(method.params),
                        json!(method.required_args),
                        json!(method.domain),
                        json!(method.status),
                        json!(method.owner_task),
                        json!(method.blocked_on),
                    )
                })
                .eq(expected.map(|row| {
                    (
                        row["name"].clone(),
                        row["params"].clone(),
                        row["required_args"].clone(),
                        row["domain"].clone(),
                        row["status"].clone(),
                        row["owner_task"].clone(),
                        row.get("blocked_on").cloned().unwrap_or(json!([])),
                    )
                }))
        );
        let grade = methods
            .iter()
            .find(|method| method.name == "grade_preview")
            .unwrap();
        assert_eq!(
            grade.params,
            ["item_id", "settings", "long_edge", "high_quality"]
        );
        assert_eq!(grade.required_args, 2);
    }

    #[test]
    fn manifest_reads_the_migrated_bootstrap_status() {
        let methods = load_methods().unwrap();
        let bootstrap = methods
            .iter()
            .find(|method| method.name == "bootstrap")
            .unwrap();
        assert_eq!(bootstrap.status, MigrationStatus::Migrated);
    }

    #[test]
    fn event_envelope_round_trips_with_stable_field_names() {
        let wire = json!({"cursor": 2, "events": [{
            "job_id": "export-1", "sequence": 2, "kind": "progress",
            "payload": {"completed": 1}, "ts": 1818194400000i64
        }]});
        let snapshot: EventSnapshot = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap(), wire);
    }
}

#[cfg(test)]
mod blocked_on_tests {
    use super::*;
    #[test]
    fn optional_dependencies_round_trip_without_changing_legacy_bytes() {
        let old = r#"{"name":"demo","params":[],"required_args":0,"domain":"test","status":"transitional","owner_task":"R9"}"#;
        let spec: MethodSpec = serde_json::from_str(old).unwrap();
        assert!(spec.blocked_on.is_empty());
        assert_eq!(serde_json::to_string(&spec).unwrap(), old);
        let mut spec = spec;
        spec.blocked_on = vec!["R15".into(), "R16".into()];
        let wire = serde_json::to_string(&spec).unwrap();
        let restored: MethodSpec = serde_json::from_str(&wire).unwrap();
        assert_eq!(restored.blocked_on, spec.blocked_on);
        assert_eq!(serde_json::to_string(&restored).unwrap(), wire);
    }
}
