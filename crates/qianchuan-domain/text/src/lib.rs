#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::Value;
pub fn product_code(raw: &Value) -> &str {
    let s = trim(raw.as_str().unwrap_or_default());
    if matches!(
        s,
        "" | "-"
            | "—"
            | "--"
            | "/"
            | "无"
            | "暂无"
            | "未设置"
            | "未填写"
            | "无货号"
            | "无款号"
            | "复制货号"
            | "复制款号"
    ) || s.contains("...")
        || s.contains('…')
        || s.chars().any(forbidden)
    {
        ""
    } else {
        s
    }
}
pub fn header(text: &str) -> String {
    text.chars()
        .filter(|&c| !whitespace(c) && !"_（()）:：*".contains(c))
        .collect::<String>()
        .to_lowercase()
        .trim_matches('\u{feff}')
        .to_owned()
}
pub fn column(text: &str) -> String {
    text.chars().filter(|&c| !whitespace(c)).collect()
}
