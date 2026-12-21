#![forbid(unsafe_code)]
use serde_json::Value;
pub type RuleResult = Result<Value, String>;
pub fn whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
pub fn trim(s: &str) -> &str {
    s.trim_matches(whitespace)
}
pub fn forbidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}
pub fn invalid<T>(message: &str) -> Result<T, String> {
    Err(format!("ValueError: {message}"))
}
pub fn valid_id(s: &str, min: usize) -> bool {
    (min..=20).contains(&s.len()) && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
pub fn python_type(v: &Value) -> &str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
        Value::Number(n) if n.is_f64() => "float",
        _ => "int",
    }
}
/// A clock supplies Unix seconds at the point a status view is requested.
pub trait Clock {
    fn now(&self) -> f64;
}
