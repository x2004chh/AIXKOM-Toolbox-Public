use super::*;
pub fn verified_api_handles(roster: &[Value], actors: &[Value]) -> Value {
    let mut result = Vec::new();
    for actor in actors {
        let matches: Vec<_> = roster.iter().filter(|r| r["id"] == *actor).collect();
        let [row] = matches.as_slice() else {
            return json!([]);
        };
        let Some(handle) = row["show_id"].as_str().filter(|s| valid_handle(s)) else {
            return json!([]);
        };
        if roster
            .iter()
            .filter(|r| {
                r["show_id"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(handle))
            })
            .count()
            != 1
        {
            return json!([]);
        }
        result.push(handle);
    }
    let list = json!(result);
    if handles(&list).as_object().is_some_and(|m| !m.is_empty()) {
        list
    } else {
        json!([])
    }
}
