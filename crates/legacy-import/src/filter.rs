use crate::Report;
use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub enum Shape {
    Leaf,
    Path,
    Leaves,
    Object(&'static [Field]),
    List(&'static [Field]),
    Map(&'static [Field]),
    ListMap,
}

#[derive(Clone, Copy)]
pub struct Field(&'static str, Shape);

const fn leaf(name: &'static str) -> Field {
    Field(name, Shape::Leaf)
}
const fn path(name: &'static str) -> Field {
    Field(name, Shape::Path)
}
const fn list(name: &'static str) -> Field {
    Field(name, Shape::Leaves)
}

pub const PREFERENCES: &[Field] = &[leaf("theme"), leaf("reduce_motion")];
pub const WATERMARK: &[Field] = &[
    leaf("kind"),
    path("image_path"),
    leaf("text"),
    leaf("color"),
    leaf("remove_white"),
    leaf("trim"),
    leaf("width_percent"),
    leaf("height_percent"),
    leaf("opacity"),
    leaf("margin"),
    leaf("angle"),
    leaf("position"),
    leaf("x_percent"),
    leaf("y_percent"),
    leaf("tiled"),
    leaf("output_format"),
    leaf("jpeg_quality"),
    leaf("watermark_id"),
    leaf("watermark_name"),
    list("watermark_ids"),
    leaf("enabled"),
];
pub const COMPRESSOR: &[Field] = &[
    leaf("watermark_mode"),
    leaf("compression_target"),
    leaf("target_percent"),
    leaf("output_layout"),
    leaf("output_mode"),
    leaf("width"),
    leaf("height"),
    leaf("target_kb"),
    list("rule_keys"),
    Field("watermark", Shape::Object(WATERMARK)),
];
pub const PRESET: &[Field] = &[
    leaf("id"),
    leaf("name"),
    Field("config", Shape::Object(WATERMARK)),
];
pub const WATERMARK_ASSET: &[Field] = &[leaf("id"), leaf("name"), path("file"), leaf("sha256")];
pub const IMPORT_FOLDER: &[Field] = &[path("root"), leaf("folder"), leaf("group")];
pub const ITEM: &[Field] = &[
    leaf("id"),
    path("path"),
    leaf("name"),
    leaf("relative_dir"),
    leaf("category"),
    leaf("sku"),
    leaf("width"),
    leaf("height"),
    leaf("size_kb"),
    path("import_root"),
    leaf("import_folder"),
    leaf("import_folder_group"),
    leaf("editor_copy"),
    leaf("error"),
];
pub const SESSION: &[Field] = &[
    leaf("schema_version"),
    leaf("tool"),
    Field("watermark", Shape::Object(WATERMARK)),
    Field("compressor", Shape::Object(COMPRESSOR)),
];
pub const HISTORY: &[Field] = &[
    leaf("id"),
    leaf("tool"),
    leaf("created_at"),
    path("output"),
    leaf("total"),
    leaf("success"),
    leaf("cancelled"),
    leaf("failed"),
    leaf("needs_review"),
];
const RESULT: &[Field] = &[
    path("source"),
    path("path"),
    leaf("type"),
    leaf("width"),
    leaf("height"),
    leaf("size_kb"),
    leaf("compliant"),
    list("warnings"),
    leaf("error"),
    leaf("sku"),
    leaf("category"),
    leaf("watermark_id"),
    leaf("watermark_name"),
    leaf("platform"),
    leaf("rule"),
];
pub const LAST_JOB: &[Field] = &[
    leaf("id"),
    leaf("tool"),
    leaf("created_at"),
    path("output"),
    leaf("total"),
    leaf("done"),
    leaf("success"),
    leaf("running"),
    leaf("cancelled"),
    leaf("interrupted"),
    leaf("error"),
    Field("failures", Shape::List(RESULT)),
    Field("results", Shape::List(RESULT)),
];
const RULE: &[Field] = &[
    leaf("folder_name"),
    leaf("image_type"),
    leaf("width"),
    leaf("height"),
    leaf("ratio"),
    leaf("output_format"),
    leaf("max_file_kb"),
    list("quality_range"),
    leaf("require_white_bg"),
    leaf("allow_alpha"),
    leaf("use_subject_detection"),
    leaf("prefer_padding"),
    leaf("fit_mode"),
    leaf("padding_strategy"),
    leaf("safe_crop"),
    leaf("preserve_full_body"),
    leaf("preserve_garment_shape"),
    leaf("min_subject_coverage"),
    leaf("max_subject_coverage"),
    leaf("allow_upscale"),
    leaf("notes"),
];
pub const RULES: &[Field] = &[
    leaf("version"),
    Field(
        "naming_defaults",
        Shape::Object(&[leaf("template"), leaf("start_index")]),
    ),
    Field(
        "platforms",
        Shape::List(&[
            leaf("code"),
            leaf("name"),
            leaf("enabled"),
            Field("rules", Shape::List(RULE)),
        ]),
    ),
];
const RUN: &[Field] = &[
    leaf("run_id"),
    leaf("account_id"),
    list("item_ids"),
    leaf("scope"),
    leaf("accept_delivery_conflicts"),
    leaf("started_at"),
    leaf("finished_at"),
    leaf("ended_by"),
];
const ATTEMPT: &[Field] = &[
    leaf("run_id"),
    leaf("item_id"),
    leaf("scope"),
    leaf("accept_delivery_conflicts"),
    leaf("started_at"),
    leaf("updated_at"),
    leaf("attempt_count"),
    leaf("stage"),
    leaf("message"),
    Field(
        "diagnostic",
        Shape::Object(&[
            leaf("stage"),
            leaf("reason"),
            leaf("recovery"),
            leaf("retryable"),
            leaf("next_action"),
            leaf("write_state"),
            leaf("reported_code"),
            leaf("evidence_level"),
            leaf("code"),
        ]),
    ),
    Field(
        "submission_events",
        Shape::List(&[leaf("code"), leaf("at")]),
    ),
];
pub const ARCHIVE: &[Field] = &[
    leaf("title"),
    leaf("archived"),
    leaf("pause_requested"),
    leaf("archived_at"),
    leaf("restored_at"),
    leaf("stop_reason"),
    leaf("updated_at"),
    leaf("run_started"),
    Field("last_run", Shape::Object(RUN)),
    Field("run_history", Shape::List(RUN)),
    Field("item_attempts", Shape::Map(ATTEMPT)),
];
pub const CONFIG: &[Field] = &[
    leaf("budget"),
    leaf("roi"),
    list("account_ids"),
    list("independent_account_ids"),
    leaf("expected_account_id"),
    leaf("roster_storage"),
    leaf("auto_accounts"),
    leaf("include_videos"),
    leaf("pause_when_empty"),
    leaf("verify_new_products"),
    leaf("commission"),
    leaf("naming_date"),
    leaf("interval"),
    leaf("name_mode"),
    Field("product_accounts", Shape::ListMap),
];
const CANDIDATE: &[Field] = &[
    leaf("id"),
    leaf("name"),
    leaf("api_id"),
    leaf("eligible"),
    leaf("reason"),
    leaf("mall"),
    leaf("authorized"),
    leaf("occupied"),
    leaf("limited"),
    leaf("issue"),
];
pub const ROSTER: &[Field] = &[
    leaf("product_id"),
    leaf("account_id"),
    Field("accounts", Shape::List(CANDIDATE)),
    leaf("accounts_complete"),
    leaf("roster_complete"),
    leaf("source"),
    leaf("requires_mall"),
    leaf("rate_limited"),
    leaf("message"),
    leaf("permission_denied"),
    leaf("service_unavailable"),
    leaf("retry_after"),
    leaf("retry_after_at"),
];

pub fn private_name(name: &str) -> bool {
    let key: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect();
    [
        "token",
        "cookie",
        "credential",
        "password",
        "secret",
        "dpapi",
        "encrypted",
        "grant",
        "apikey",
        "authorization",
        "accesskey",
        "sessionid",
        "browserprofile",
        "webviewprofile",
        "本机授权",
        "专用会话",
        "登录凭据",
    ]
    .iter()
    .any(|part| key.contains(part))
        || matches!(
            key.as_str(),
            "authorizationheader" | "auth" | "authcode" | "bearer"
        )
}

fn sensitive_text(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "bearer ",
        "token=",
        "token:",
        "cookie=",
        "cookie:",
        "password=",
        "password:",
        "authorization:",
        "secret=",
        "secret:",
        "api_key=",
        "api_key:",
        "credential=",
    ]
    .iter()
    .any(|part| text.contains(part))
}

pub fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

pub fn blocked_key(key: &str, report: &mut Report) -> bool {
    if private_name(key) {
        report.skip("credential_fields");
        return true;
    }
    if matches!(key, "run_pid" | "run_stamp") {
        report.skip("transient_fields");
        return true;
    }
    false
}

pub fn object(value: &Value, fields: &[Field], report: &mut Report) -> Option<Map<String, Value>> {
    let Some(entries) = value.as_object() else {
        report.skip("invalid_fields");
        return None;
    };
    let mut output = Map::new();
    for (key, value) in entries {
        if blocked_key(key, report) {
            continue;
        }
        if let Some(field) = fields.iter().find(|f| f.0 == key) {
            if let Some(value) = filter(value, field.1, report) {
                output.insert(key.clone(), value);
            }
        } else {
            report.skip("unknown_fields");
        }
    }
    Some(output)
}

pub fn filter(value: &Value, shape: Shape, report: &mut Report) -> Option<Value> {
    match shape {
        Shape::Leaf | Shape::Path if !value.is_array() && !value.is_object() => {
            if let Some(text) = value.as_str() {
                if sensitive_text(text) {
                    report.skip("credential_fields");
                    return None;
                }
                if matches!(shape, Shape::Path) {
                    report.note_path(text);
                }
            } else if matches!(shape, Shape::Path) && !value.is_null() {
                report.skip("invalid_fields");
                return None;
            }
            return Some(value.clone());
        }
        Shape::Object(_) if value.is_null() => return Some(Value::Null),
        Shape::Object(fields) => return object(value, fields, report).map(Value::Object),
        Shape::Leaves | Shape::List(_) => {
            if let Some(list) = value.as_array() {
                let child = match shape {
                    Shape::List(fields) => Shape::Object(fields),
                    _ => Shape::Leaf,
                };
                return Some(Value::Array(
                    list.iter()
                        .filter_map(|item| filter(item, child, report))
                        .collect(),
                ));
            }
        }
        Shape::Map(_) | Shape::ListMap => {
            if let Some(map) = value.as_object() {
                let child = match shape {
                    Shape::Map(fields) => Shape::Object(fields),
                    _ => Shape::Leaves,
                };
                return Some(Value::Object(
                    map.iter()
                        .filter_map(|(k, v)| {
                            if blocked_key(k, report) {
                                return None;
                            }
                            if !safe_id(k) {
                                report.skip("invalid_fields");
                                return None;
                            }
                            filter(v, child, report).map(|value| (k.clone(), value))
                        })
                        .collect(),
                ));
            }
        }
        _ => {}
    }
    report.skip("invalid_fields");
    None
}

pub const SESSION_FILE: &[Field] = &[
    path("output"),
    Field("session", Shape::Object(SESSION)),
    Field("items", Shape::List(ITEM)),
];
pub const WM_TEMPLATE: &[Field] = &[
    leaf("version"),
    leaf("tool"),
    Field("config", Shape::Object(WATERMARK)),
];
pub const COMP_TEMPLATE: &[Field] = &[
    leaf("version"),
    leaf("tool"),
    Field("config", Shape::Object(COMPRESSOR)),
];
