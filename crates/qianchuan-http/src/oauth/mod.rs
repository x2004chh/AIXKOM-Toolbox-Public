//! Desktop-local authorization. Credentials never implement public serialization.
#[cfg(all(feature = "test-doubles", not(debug_assertions)))]
compile_error!("test-doubles requires a debug build");

pub mod accounts;
pub mod grant_store;
mod listener;
pub mod runtime;
pub mod transport;

use serde_json::Value;
use std::fmt;

#[derive(Clone)]
pub struct Secret(String);
impl Secret {
    pub fn new(value: String) -> Self {
        Self(value)
    }
    pub(super) fn expose(&self) -> &str {
        &self.0
    }
    pub fn matches(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Only locally authored messages and validated metadata may enter this type.
#[derive(Clone, Debug)]
pub struct OAuthError {
    pub message: String,
    pub detail: Option<Value>,
    pub expired: bool,
}
impl OAuthError {
    pub(super) fn local(message: &str) -> Self {
        Self {
            message: message.into(),
            detail: None,
            expired: false,
        }
    }
}
impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for OAuthError {}

#[derive(Clone)]
pub struct Grant(pub(super) Value);
impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Grant([REDACTED])")
    }
}
impl Grant {
    pub(super) fn parse(value: Value) -> Option<Self> {
        (value.is_object()
            && matches!(value["mode"].as_str(), Some("oauth" | "manual"))
            && value["token"].as_str().is_some_and(|v| !v.is_empty()))
        .then_some(Self(value))
    }
}

pub(super) fn id(value: &Value, label: &str) -> Result<String, OAuthError> {
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    let s = text.trim();
    if s.len() <= 19
        && !s.starts_with('0')
        && !s.is_empty()
        && s.bytes().all(|c| c.is_ascii_digit())
        && s.parse::<i64>().is_ok()
    {
        Ok(s.into())
    } else {
        Err(OAuthError::local(&format!("请填写完整的数字{label}。")))
    }
}

pub(super) fn scrub(text: &str, private: &[&str]) -> String {
    private
        .iter()
        .filter(|s| !s.is_empty())
        .fold(text.to_owned(), |s, secret| {
            s.replace(secret, "[敏感信息已隐藏]")
        })
}
pub(super) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Number(_) => v.as_f64().is_none_or(|n| n != 0.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_and_grants_have_no_debug_or_public_serialization() {
        let sentinel = "synthetic-private-marker";
        assert!(!format!("{:?}", Secret::new(sentinel.into())).contains(sentinel));
        let grant =
            Grant::parse(serde_json::json!({"mode":"oauth","token":sentinel,"secret":sentinel}))
                .unwrap();
        assert!(!format!("{grant:?}").contains(sentinel));
    }
}
