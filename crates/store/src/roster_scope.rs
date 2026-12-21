/// Stable cache scope key compatible with Python's sorted string list.
pub fn scope_key(mut handles: Vec<String>) -> String {
    handles.sort_unstable();
    serde_json::to_string(&handles).expect("a string list is always serializable")
}
