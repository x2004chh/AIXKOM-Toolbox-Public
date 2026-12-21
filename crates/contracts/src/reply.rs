use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BridgeErrorCode {
    NotMigrated,
    InvalidArgs,
    Cancelled,
    Busy,
    Internal,
    ForbiddenWrite,
}

/// AppApi's wrapped operations return top-level ok: true and data
/// (including JSON null for a dismissed file picker). Other operations return
/// their business object directly, including bootstrap and image previews,
/// or only {ok: true} for some acknowledgements. The Rust transport always
/// has ok and wraps a flat business result in data; R3 adapts per method.
///
/// Failures keep AppApi's top-level human-readable error and optional
/// diagnostic object, with ok: false and a stable transport code.
/// The legacy main.jsx call helper throws Error(result.error) on a truthy
/// error string and attaches result.diagnostic to the exception when present.
/// It returns the full legacy result on success without unwrapping data.
#[derive(Debug, Serialize)]
pub struct BridgeReply {
    ok: bool,
    #[serde(flatten)]
    body: ReplyBody,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ReplyBody {
    Success {
        data: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        stale: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        query_seq: Option<u64>,
    },
    Failure {
        code: BridgeErrorCode,
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Box<Value>>,
    },
}

impl BridgeReply {
    /// Attach a host read sequence to a fresh success. Failures and stale replies
    /// retain their original shape and sequence.
    pub fn with_query_seq(mut self, sequence: u64) -> Self {
        if let ReplyBody::Success {
            stale: None,
            query_seq,
            ..
        } = &mut self.body
        {
            *query_seq = Some(sequence);
        }
        self
    }

    pub fn success(data: Value) -> Self {
        Self {
            ok: true,
            body: ReplyBody::Success {
                data,
                stale: None,
                query_seq: None,
            },
        }
    }

    /// Matches the AppApi response from an out-of-date asynchronous read.
    pub fn stale_read(query_seq: u64) -> Self {
        Self {
            ok: true,
            body: ReplyBody::Success {
                data: Value::Null,
                stale: Some(true),
                query_seq: Some(query_seq),
            },
        }
    }

    pub fn failure(code: BridgeErrorCode, message: &str, diagnostic: Option<Value>) -> Self {
        Self {
            ok: false,
            body: ReplyBody::Failure {
                code,
                error: public_reason(message),
                diagnostic: diagnostic.filter(Value::is_object).map(redact_diagnostic),
                data: None,
            },
        }
    }

    /// Only for the original desktop.py:845–846 failure state attachment.
    pub fn with_failure_data(mut self, value: Value) -> Self {
        if let ReplyBody::Failure { data, .. } = &mut self.body {
            *data = Some(Box::new(value));
        }
        self
    }
}

const SENSITIVE_KEY: &str = r"(?:app[ _-]?secret|client[ _-]?secret|access[ _-]?token|refresh[ _-]?token|auth(?:orization)?[ _-]?code|api[ _-]?key|token|password|passwd|secret|credentials?|应用密钥|授权令牌|访问令牌|刷新令牌|密码|验证码)";
const FALLBACK: &str = "当前步骤未取得可核实的结果。";
static DIAGNOSTIC_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^(?:{SENSITIVE_KEY}|authorization|set-cookie|cookie)$"
    ))
    .unwrap()
});
static REDACTIONS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r#"(?i)["']?\b(?:authorization|set-cookie|cookie)["']?\s*[:=：][^\r\n]*"#, "[认证信息已隐藏]"),
        (r"(?i)\bBearer\s+[^\s,;，；]+", "[认证信息已隐藏]"),
        (r#"(?i)["']?SENSITIVE_KEY["']?\s*[:=：]\s*(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;，；。}\]]+)"#, "[敏感信息已隐藏]"),
        (r#"(?i)https?://[^\s<>"']+"#, "[链接已隐藏]"),
        (r#"(?i)(?:"[a-z]:[\\/][^"]*"|'[a-z]:[\\/][^']*'|[a-z]:[\\/][^\s<>"']+)"#, "[本机路径已隐藏]"),
        (r#"\\\\[^\s<>"']+"#, "[本机路径已隐藏]"),
        (r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b", "[令牌已隐藏]"),
        (r"[A-Za-z0-9_+/=-]{40,}", "[敏感信息已隐藏]"),
        (r"[0-9A-Fa-f]{32,}", "[敏感信息已隐藏]"),
    ]
    .into_iter()
    .map(|(pattern, replacement)| {
        (Regex::new(&pattern.replace("SENSITIVE_KEY", SENSITIVE_KEY)).unwrap(), replacement)
    })
    .collect()
});
static TRACEBACK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bTraceback\b").unwrap());
static LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[(?:认证信息|敏感信息|链接|本机路径|令牌)已隐藏\]").unwrap());

fn redact_text(value: &str) -> String {
    let decoded = html_escape::decode_html_entities(value);
    let mut raw = TRACEBACK
        .splitn(&decoded, 2)
        .next()
        .unwrap_or_default()
        .to_owned();
    for (pattern, replacement) in REDACTIONS.iter() {
        raw = pattern.replace_all(&raw, *replacement).into_owned();
    }
    raw.split(|c: char| c.is_whitespace() || c.is_ascii_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Apply the AppApi public_reason rules to public error prose, with an extra
/// conservative mask for standalone long token-like strings (40+ characters).
pub fn public_reason(value: &str) -> String {
    let text = redact_text(value);
    let explanation = LABEL.replace_all(&text, "");
    if !explanation
        .chars()
        .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
    {
        return FALLBACK.to_owned();
    }
    text.chars().take(350).collect()
}

/// Reuse the public error masks with the original caller's trusted fallback.
pub fn public_reason_with_fallback(value: &str, fallback: &str) -> String {
    let reason = public_reason(value);
    if reason != FALLBACK {
        return reason;
    }
    let text = redact_text(value);
    let explanation = LABEL.replace_all(&text, "");
    if explanation
        .chars()
        .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
    {
        reason
    } else {
        fallback.to_owned()
    }
}

fn redact_diagnostic(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text(&text).chars().take(350).collect()),
        Value::Array(values) => Value::Array(values.into_iter().map(redact_diagnostic).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .filter(|(key, _)| !DIAGNOSTIC_KEY.is_match(key) && redact_text(key) == *key)
                .map(|(key, value)| (key, redact_diagnostic(value)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_success_and_error_fields_remain_at_the_top_level() {
        assert_eq!(
            serde_json::to_value(BridgeReply::success(Value::Null)).unwrap(),
            json!({"ok": true, "data": null})
        );
        assert_eq!(
            serde_json::to_value(BridgeReply::stale_read(4)).unwrap(),
            json!({"ok": true, "data": null, "stale": true, "query_seq": 4})
        );
        assert_eq!(
            serde_json::to_value(BridgeReply::failure(
                BridgeErrorCode::NotMigrated,
                "该方法尚未迁移。",
                None
            ))
            .unwrap(),
            json!({"ok": false, "code": "not_migrated", "error": "该方法尚未迁移。"})
        );
    }

    #[test]
    fn masks_credentials_paths_links_and_tracebacks() {
        let value = public_reason(
            r#"核对失败 token=&quot;plain-secret&quot; Bearer second-secret, https://example.test/a "C:\Private Name\x" \\Server\share eyJaa.bbb.CCC abcdef0123456789abcdef0123456789 RandomToken_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa Traceback ignored"#,
        );
        for secret in [
            "plain-secret",
            "second-secret",
            "example.test",
            "Private",
            "Server",
            "eyJaa",
            "abcdef0123",
            "RandomToken",
            "ignored",
        ] {
            assert!(!value.contains(secret), "{value}");
        }
        assert!(value.starts_with("核对失败"));
        assert_eq!(public_reason("Bearer confidential"), FALLBACK);
        assert_eq!(public_reason(&"失败".repeat(200)).chars().count(), 350);
    }

    #[test]
    fn diagnostic_keeps_structured_fields_and_scrubs_nested_strings() {
        let wire = serde_json::to_value(BridgeReply::failure(
            BridgeErrorCode::Internal,
            "核对失败",
            Some(json!({
                "code": "connection", "retryable": true, "plan_id": "123456789012345678",
                "details": [{"reason": "网络异常 token=synthetic", "cookie": "synthetic"}]
            })),
        ))
        .unwrap();
        assert_eq!(
            wire["diagnostic"],
            json!({
                "code": "connection", "retryable": true, "plan_id": "123456789012345678",
                "details": [{"reason": "网络异常 [敏感信息已隐藏]"}]
            })
        );
    }
}

#[cfg(test)]
mod sequence_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn attaches_only_to_fresh_success() {
        assert_eq!(
            serde_json::to_value(BridgeReply::success(json!({"items":[]})).with_query_seq(7))
                .unwrap(),
            json!({"ok":true,"data":{"items":[]},"query_seq":7})
        );
        assert_eq!(
            serde_json::to_value(BridgeReply::stale_read(3).with_query_seq(7)).unwrap(),
            json!({"ok":true,"data":null,"stale":true,"query_seq":3})
        );
        assert_eq!(
            serde_json::to_value(
                BridgeReply::failure(BridgeErrorCode::Busy, "请先登录。", None).with_query_seq(7)
            )
            .unwrap(),
            json!({"ok":false,"code":"busy","error":"请先登录。"})
        );
    }
}

#[cfg(test)]
mod failure_data_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failure_layout_and_complete_wire_bytes_remain_stable() {
        assert!(std::mem::size_of::<BridgeReply>() <= 128);
        let make = || {
            BridgeReply::failure(
                BridgeErrorCode::InvalidArgs,
                "核对失败",
                Some(json!({"stage":"publish","write_state":"unknown"})),
            )
        };
        assert_eq!(
            serde_json::to_string(&make()).unwrap(),
            r#"{"ok":false,"code":"invalid_args","error":"核对失败","diagnostic":{"stage":"publish","write_state":"unknown"}}"#
        );
        assert_eq!(
            serde_json::to_string(&make().with_failure_data(json!({"rows":[]}))).unwrap(),
            r#"{"ok":false,"code":"invalid_args","error":"核对失败","diagnostic":{"stage":"publish","write_state":"unknown"},"data":{"rows":[]}}"#
        );
        assert_eq!(
            serde_json::to_string(&BridgeReply::failure(
                BridgeErrorCode::Busy,
                "请先登录。",
                None
            ))
            .unwrap(),
            r#"{"ok":false,"code":"busy","error":"请先登录。"}"#
        );
    }

    #[test]
    fn failure_state_attachment_preserves_existing_fields_order_and_unscrubbed_status() {
        let status =
            json!({"rows":[{"product_id":"100002","message":"https://synthetic.invalid/state"}]});
        let make = || {
            BridgeReply::failure(
                BridgeErrorCode::InvalidArgs,
                "核对失败",
                Some(json!({"stage":"publish","write_state":"unknown"})),
            )
        };
        let original = serde_json::to_value(make()).unwrap();
        assert!(original.get("data").is_none());
        let value =
            serde_json::to_value(make().with_failure_data(status.clone()).with_query_seq(5))
                .unwrap();
        let mut expected = original;
        expected["data"] = status;
        assert_eq!(value, expected);
        assert_eq!(
            value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["ok", "code", "error", "diagnostic", "data"]
        );
        assert!(value.get("query_seq").is_none());
    }

    #[test]
    fn failure_data_method_does_not_change_success_or_stale_replies() {
        assert_eq!(
            serde_json::to_value(
                BridgeReply::success(json!({"original":true}))
                    .with_failure_data(json!({"discard":true}))
            )
            .unwrap(),
            json!({"ok":true,"data":{"original":true}})
        );
        assert_eq!(
            serde_json::to_value(
                BridgeReply::stale_read(3).with_failure_data(json!({"discard":true}))
            )
            .unwrap(),
            json!({"ok":true,"data":null,"stale":true,"query_seq":3})
        );
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn original_fallback_corpus_preserves_default_and_records_custom_results() {
        let cases: Value =
            serde_json::from_str(include_str!("../../../migration/r17/d/fallback-cases.json"))
                .unwrap();
        let mut results = vec![];
        for case in cases.as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            assert_eq!(
                public_reason_with_fallback(input, FALLBACK),
                public_reason(input)
            );
            let baseline = public_reason(input);
            let values = ["", "未能完成本款草稿。"]
                .map(|fallback| public_reason_with_fallback(input, fallback));
            results.push(json!({"name":case["name"],"baseline":baseline,"results":values}));
        }
        if let Some(path) = std::env::var_os("R17D_FALLBACK_OUTPUT") {
            std::fs::write(path, serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        }
        assert_eq!(public_reason_with_fallback("English only", ""), "");
        assert_eq!(
            public_reason_with_fallback("English only", "未能完成本款草稿。"),
            "未能完成本款草稿。"
        );
        assert_eq!(public_reason_with_fallback(FALLBACK, ""), FALLBACK);
    }
}
