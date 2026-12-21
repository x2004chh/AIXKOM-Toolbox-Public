pub fn classify(code: Option<i64>, status: Option<u16>, unavailable: bool) -> &'static str {
    if matches!(status, Some(408 | 504)) {
        "service"
    } else if code == Some(40100) || status == Some(429) {
        "rate_limit"
    } else if unavailable || code == Some(50000) || matches!(status, Some(500..=599)) {
        "service"
    } else if matches!(code, Some(40102 | 40104)) || status == Some(401) {
        "auth"
    } else if code == Some(40002) {
        "permission"
    } else if status == Some(402) {
        "quota"
    } else if code == Some(40001) || matches!(status, Some(400 | 422)) {
        "invalid_input"
    } else if status == Some(403) {
        "forbidden"
    } else {
        "platform"
    }
}
