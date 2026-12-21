use serde_json::{Value, json};

use crate::sanitize::{
    Object, Sanitizer, allowed, array, article_number, boolean, epoch, evidence, fingerprint, id,
    ids, iso, list_json, pick, public_room, safe_number, safe_uint, string, strings,
};

const ENGINES: &[&str] = &["original", "hotclip"];
const JOB_STATES: &[&str] = &[
    "queued",
    "running",
    "paused",
    "completed",
    "failed",
    "cancelled",
    "interrupted",
    "review",
];
const COMPLETION_STATES: &[&str] = &[
    "pending",
    "accepted",
    "skipped",
    "done",
    "completed",
    "acknowledged",
];
const NAMING_STATES: &[&str] = &["ready", "needs_input", "skipped"];
const STEP_TYPES: &[&str] = &[
    "transcript",
    "subtitle",
    "burn_subtitle",
    "burn_danmaku",
    "commerce_clip",
];

pub(super) fn convert(
    kind: &str,
    key: &str,
    row: &Value,
    clean: &mut Sanitizer<'_>,
) -> Option<(String, Value)> {
    match kind {
        "record" => return monitor(row),
        "record_completion"
        | "record_naming_session"
        | "record_naming_asset"
        | "record_naming_batch" => return recorder_history(kind, row, clean),
        "verified_article" => return article(row, clean),
        _ => {}
    }
    let value: Value = serde_json::from_str(row["payload"].as_str()?).ok()?;
    let schema = value.as_object()?.get("schemaVersion");
    if schema.is_some_and(|version| version.as_u64() != Some(1)) {
        return None;
    }
    if kind != "drafts" {
        let expected = if kind == "rule_history" {
            row["pack_id"].as_str()?
        } else {
            key
        };
        if value["id"].as_str()? != expected {
            return None;
        }
    }
    let (version, mut payload) = match kind {
        "rule_packs" | "rule_history" | "rule_deleted" => {
            let version = safe_uint(&value["version"]).filter(|&n| n > 0)?;
            if matches!(kind, "rule_packs" | "rule_history")
                && row["version"].as_u64() != Some(version)
            {
                return None;
            }
            let mut pack = rules(&value)?;
            let stamp = if kind == "rule_history" {
                "created_at"
            } else {
                "deleted_at"
            };
            if kind != "rule_packs" {
                pack.insert(stamp.to_owned(), iso(&row[stamp])?);
            }
            (version, pack)
        }
        "drafts" => match key {
            "rule-editor" => (safe_uint(&value["version"])?, rules(&value)?),
            "editing-defaults" | "editing-defaults-hotclip" => (1, plan(&value)?),
            _ => return None,
        },
        "jobs" => (1, job(&value, clean)?),
        "workbench_media" => (
            value["generation"].as_u64().unwrap_or(0),
            media(&value, clean)?,
        ),
        "rule_learning" => (1, learning(&value, clean)?),
        "studio_audits" => (1, audit(&value, clean)?),
        _ => return None,
    };
    if matches!(
        kind,
        "jobs" | "rule_learning" | "studio_audits" | "rule_history" | "rule_deleted"
    ) {
        payload.insert("historical_only".into(), json!(true));
    }
    Some((version.to_string(), Value::Object(payload)))
}

fn rules(value: &Value) -> Option<Object> {
    let mut output = Object::new();
    output.insert("id".into(), id(&value["id"])?);
    output.insert("name".into(), string(&value["name"])?);
    let family = if value["id"] == "aixkom-fashion" {
        "release_seed_family"
    } else {
        "workspace"
    };
    output.insert("origin_family".into(), json!(family));
    pick(value, &["description"], string, &mut output);
    let mut rules = Object::new();
    let source = &value["rules"];
    source.as_object()?;
    pick(
        source,
        &[
            "products",
            "excluded_products",
            "keep_keywords",
            "drop_keywords",
            "hard_reject_keywords",
            "regex_filter_patterns",
            "hard_reject_patterns",
            "ai_prompt_constraints",
        ],
        strings,
        &mut rules,
    );
    if let Some(map) = source["product_aliases"].as_object() {
        let aliases = map
            .iter()
            .filter_map(|(k, v)| {
                let term = crate::sanitize::text(k)?;
                if !sensitive_alias(term) {
                    Some((term.to_owned(), strings(v)?))
                } else {
                    None
                }
            })
            .collect();
        rules.insert("product_aliases".into(), Value::Object(aliases));
    }
    let mut constraints = Object::new();
    let clip = &source["clip_constraints"];
    pick(
        clip,
        &[
            "min_clip_seconds",
            "max_clip_seconds",
            "optimal_clip_seconds",
            "target_min_clip_seconds",
            "target_max_clip_seconds",
            "max_gap_seconds",
            "min_sentence_count",
        ],
        safe_number,
        &mut constraints,
    );
    pick(
        clip,
        &["prefer_complete_product_explanation"],
        boolean,
        &mut constraints,
    );
    if !constraints.is_empty() {
        rules.insert("clip_constraints".into(), Value::Object(constraints));
    }
    if rules.is_empty() {
        return None;
    }
    output.insert("rules".into(), Value::Object(rules));
    Some(output)
}

fn sensitive_alias(term: &str) -> bool {
    matches!(
        term.to_ascii_lowercase().as_str(),
        "cookie"
            | "authorization"
            | "token"
            | "password"
            | "request_headers"
            | "apikey"
            | "secret"
            | "browser_profile"
            | "wechat_binding"
    )
}

fn plan(value: &Value) -> Option<Object> {
    let mut output = Object::new();
    output.insert("engine".into(), allowed(&value["engine"], ENGINES)?);
    pick(value, &["useAi", "autoLearn"], boolean, &mut output);
    pick(value, &["genreId"], id, &mut output);
    pick(
        value,
        &["genreCustom", "focus", "exclude"],
        string,
        &mut output,
    );
    pick(
        value,
        &["clipLength"],
        |v| allowed(v, &["short", "standard", "long", "extended"]),
        &mut output,
    );
    pick(
        value,
        &["outputKind"],
        |v| allowed(v, &["rough", "finished"]),
        &mut output,
    );
    pick(value, &["maxClips"], safe_number, &mut output);
    Some(output)
}

fn job(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Object> {
    let mut output = Object::new();
    output.insert(
        "historical_status".into(),
        match allowed(&value["status"], JOB_STATES)?.as_str()? {
            "queued" | "running" | "paused" | "interrupted" => json!("unfinished"),
            status => json!(status),
        },
    );
    output.insert("source".into(), clean.reference(&value["path"], false)?);
    pick(value, &["createdAt", "updatedAt"], iso, &mut output);
    pick(
        value,
        &["auditId", "learningId", "mediaId"],
        id,
        &mut output,
    );
    pick(value, &["sourceFingerprint"], fingerprint, &mut output);
    pick(
        value,
        &["origin"],
        |v| allowed(v, &["recording", "batch", "manual", "automation"]),
        &mut output,
    );
    if let Some(plan) = plan(&value["plan"]) {
        output.insert("plan".into(), Value::Object(plan));
    }
    if let Some(outputs) = clean.references(&value["result"]["outputs"]) {
        output.insert("outputs".into(), outputs);
    }
    pick(&value["result"], &["count"], safe_number, &mut output);
    Some(output)
}

fn media(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Object> {
    let mut output = Object::new();
    output.insert("source".into(), clean.reference(&value["path"], false)?);
    pick(value, &["name", "accountFolder"], string, &mut output);
    pick(
        value,
        &["size", "recordId", "generation"],
        safe_number,
        &mut output,
    );
    pick(value, &["fingerprint"], fingerprint, &mut output);
    pick(value, &["createdAt"], iso, &mut output);
    pick(value, &["parentSourceId", "supersededBy"], id, &mut output);
    pick(value, &["edited"], boolean, &mut output);
    pick(
        value,
        &["sourceKind"],
        |v| allowed(v, &["rough"]),
        &mut output,
    );
    path_array(value, &["outputs", "previousPaths"], clean, &mut output);
    let mut engine_outputs = Object::new();
    let mut hidden = Object::new();
    for &engine in ENGINES {
        if let Some(refs) = clean.references(&value["engineOutputs"][engine]) {
            engine_outputs.insert(engine.into(), refs);
        }
        if value["hiddenFrom"][engine] == true {
            hidden.insert(engine.into(), json!(true));
        }
    }
    if !engine_outputs.is_empty() {
        output.insert("engineOutputs".into(), Value::Object(engine_outputs));
    }
    if !hidden.is_empty() {
        output.insert("hiddenFrom".into(), Value::Object(hidden));
    }
    Some(output)
}

fn path_array(value: &Value, fields: &[&str], clean: &mut Sanitizer<'_>, out: &mut Object) {
    for &key in fields {
        if let Some(paths) = clean.references(&value[key]) {
            out.insert(key.to_owned(), paths);
        }
    }
}

fn review_fields(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Object> {
    let mut output = Object::new();
    output.insert("engine".into(), allowed(&value["engine"], ENGINES)?);
    output.insert(
        "source".into(),
        clean.reference(&value["sourcePath"], false)?,
    );
    output.insert("createdAt".into(), iso(&value["createdAt"])?);
    output.insert("packId".into(), id(&value["packId"])?);
    pick(value, &["jobId"], id, &mut output);
    pick(value, &["packName"], string, &mut output);
    Some(output)
}

fn time_range(item: &Value, output: &mut Object) -> Option<()> {
    let start = safe_number(&item["startSec"])?;
    let end = safe_number(&item["endSec"])?;
    if end.as_f64()? <= start.as_f64()? {
        return None;
    }
    output.insert("startSec".into(), start);
    output.insert("endSec".into(), end);
    Some(())
}

fn audit(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Object> {
    let mut output = review_fields(value, clean)?;
    pick(value, &["genreId", "learningId"], id, &mut output);
    pick(value, &["useAi"], boolean, &mut output);
    output.insert(
        "packVersion".into(),
        json!(safe_uint(&value["packVersion"])?),
    );
    let items = array(&value["items"], |item| {
        let mut output = Object::new();
        time_range(item, &mut output)?;
        output.insert(
            "verdict".into(),
            allowed(&item["verdict"], &["pass", "skip"])?,
        );
        pick(item, &["title", "product"], string, &mut output);
        pick(item, &["reasons"], strings, &mut output);
        pick(item, &["id"], safe_number, &mut output);
        Some(Value::Object(output))
    })?;
    if items.as_array()?.len() != value["items"].as_array()?.len() {
        clean.unexplained_evidence += 1;
        return None;
    }
    output.insert("items".into(), items);
    Some(output)
}

fn learning(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Object> {
    let mut output = review_fields(value, clean)?;
    output.insert(
        "status".into(),
        allowed(
            &value["status"],
            &["applied", "unchanged", "disabled", "removed"],
        )?,
    );
    pick(
        value,
        &["beforeVersion", "afterVersion"],
        safe_number,
        &mut output,
    );
    let actions = array(&value["actions"], |action| {
        let category = allowed(
            &action["category"],
            &[
                "keep_keywords",
                "drop_keywords",
                "hard_reject_keywords",
                "product_aliases",
            ],
        )?;
        let status = allowed(
            &action["status"],
            &[
                "added",
                "duplicate",
                "conflict",
                "insufficient",
                "temporary",
                "unsupported",
            ],
        )?;
        let mut result =
            json!({"category":category,"status":status,"term":string(&action["term"])?});
        let body = result.as_object_mut()?;
        pick(action, &["product", "reason"], string, body);
        if let Some(evidence) = array(&action["evidence"], |item| {
            let mut output = Object::new();
            time_range(item, &mut output)?;
            output.insert("text".into(), string(&item["text"])?);
            Some(Value::Object(output))
        }) {
            if evidence.as_array()?.len() != action["evidence"].as_array()?.len() {
                clean.unexplained_evidence += 1;
            }
            body.insert("evidence".into(), evidence);
        }
        Some(result)
    })?;
    if actions.as_array()?.len() != value["actions"].as_array()?.len() {
        clean.unexplained_evidence += 1;
    }
    output.insert("actions".into(), actions);
    Some(output)
}

fn monitor(value: &Value) -> Option<(String, Value)> {
    let version = if value["options_version"].is_null() {
        1
    } else {
        value["options_version"].as_u64()?
    };
    if ![1, 2].contains(&version) {
        return None;
    }
    let mut output = Object::new();
    let platform = value["platform"].as_str().unwrap_or("");
    let (provider, url) = ["monitor_page", "url"]
        .iter()
        .filter_map(|key| value[key].as_str())
        .find_map(|url| public_room(url, platform))?;
    output.insert("room_url".into(), Value::from(url));
    output.insert("platform".into(), Value::from(provider));
    output.insert("status".into(), json!("paused"));
    output.insert("arm".into(), json!(false));
    pick(
        value,
        &[
            "anchor",
            "resolution",
            "video_name",
            "naming_anchor",
            "quality",
        ],
        string,
        &mut output,
    );
    pick(value, &["naming_session_id"], id, &mut output);
    pick(
        value,
        &["interval", "segment", "danmaku_offset_seconds"],
        safe_number,
        &mut output,
    );
    pick(
        value,
        &["format"],
        |v| allowed(v, &["mp4", "flv", "ts", "mkv"]),
        &mut output,
    );
    pick(
        value,
        &["recording_mode"],
        |v| allowed(v, &["stream", "mumu"]),
        &mut output,
    );
    pick(
        value,
        &["naming_enabled", "removed", "to_text", "record_danmaku"],
        boolean,
        &mut output,
    );
    timestamp_fields(value, &["start_time", "recording_started_at"], &mut output);
    add_steps(value, "workflow_steps", &mut output);
    Some((version.to_string(), Value::Object(output)))
}

fn timestamp_fields(value: &Value, fields: &[&str], output: &mut Object) {
    for &key in fields {
        if let Some(ms) = epoch(&value[key]) {
            output.insert(format!("{key}_ms"), ms);
        }
    }
}

fn add_steps(row: &Value, key: &str, out: &mut Object) {
    if let Some(steps) = list_json(&row[key]).and_then(|v| {
        array(&v, |v| {
            let v = if v.is_object() { &v["type"] } else { v };
            allowed(v, STEP_TYPES)
        })
    }) {
        out.insert("workflow_step_types".into(), steps);
    }
}

fn recorder_history(
    kind: &str,
    value: &Value,
    clean: &mut Sanitizer<'_>,
) -> Option<(String, Value)> {
    let mut out = Object::new();
    out.insert("historical_only".into(), json!(true));
    if kind != "record_naming_asset" {
        out.insert("record_id".into(), json!(safe_uint(&value["record_id"])?));
    }
    let mut version = 1;
    match kind {
        "record_completion" => {
            out.insert(
                "historical_status".into(),
                allowed(&value["status"], COMPLETION_STATES)?,
            );
            let files = array(&list_json(&value["files"])?, |item| {
                let source = clean.reference(
                    if item.is_object() {
                        &item["path"]
                    } else {
                        item
                    },
                    false,
                )?;
                let mut out = Object::new();
                out.insert("source".into(), source);
                pick(item, &["size", "durationSec"], safe_number, &mut out);
                Some(Value::Object(out))
            })?;
            if files.as_array()?.is_empty() {
                return None;
            }
            out.insert("sealed_files".into(), files);
            timestamp_fields(value, &["created_at"], &mut out);
            add_steps(value, "steps", &mut out);
        }
        "record_naming_session" => {
            version = value["revision"].as_u64().unwrap_or(0);
            pick(value, &["room_id"], id, &mut out);
            pick(value, &["anchor", "base_name"], string, &mut out);
            pick(
                value,
                &["late_capture", "published", "ended"],
                boolean,
                &mut out,
            );
            pick(
                value,
                &["time_source"],
                |v| allowed(v, &["platform", "observed"]),
                &mut out,
            );
            if let Some(status) = allowed(&value["status"], NAMING_STATES) {
                out.insert("naming_outcome".into(), status);
            }
            timestamp_fields(
                value,
                &["started_at", "detected_at", "due_at", "captured_at"],
                &mut out,
            );
            if let Some(reference) = clean.reference(&value["output_dir"], true) {
                out.insert("output".into(), reference);
            }
            if let Some(products) =
                list_json(&value["products"]).and_then(|v| array(&v, |v| naming_product(v, clean)))
            {
                out.insert("products".into(), products);
            }
            add_steps(value, "workflow_steps", &mut out);
        }
        "record_naming_asset" => {
            out.insert("session_id".into(), id(&value["session_id"])?);
            out.insert(
                "archive_status".into(),
                allowed(&value["status"], &["published", "archived"])?,
            );
            out.insert(
                "sealed_file".into(),
                clean.reference(&value["path"], false)?,
            );
            pick(value, &["batch_id"], id, &mut out);
            pick(value, &["ordinal"], safe_number, &mut out);
            pick(
                value,
                &["source"],
                |v| allowed(v, &["recording", "segment", "final", "merged"]),
                &mut out,
            );
        }
        "record_naming_batch" => {
            out.insert("session_id".into(), id(&value["session_id"])?);
            out.insert(
                "archive_status".into(),
                allowed(&value["status"], &["done", "skipped", "archived"])?,
            );
            out.insert("asset_ids".into(), ids(&list_json(&value["assets"])?)?);
            add_steps(value, "steps", &mut out);
        }
        _ => return None,
    }
    Some((version.to_string(), Value::Object(out)))
}

fn naming_product(value: &Value, clean: &mut Sanitizer<'_>) -> Option<Value> {
    let mut output = Object::new();
    output.insert("position".into(), json!(safe_uint(&value["position"])?));
    pick(value, &["product_id"], id, &mut output);
    pick(value, &["title"], string, &mut output);
    pick(value, &["article_no"], article_number, &mut output);
    if let Some(items) = value["evidence"].as_array() {
        let proof: Vec<_> = items
            .iter()
            .filter_map(|entry| evidence(entry, output.get("article_no").unwrap_or(&Value::Null)))
            .collect();
        clean.unexplained_evidence += items.len() - proof.len();
        output.insert("evidence".into(), Value::Array(proof));
    }
    Some(Value::Object(output))
}

fn article(value: &Value, clean: &mut Sanitizer<'_>) -> Option<(String, Value)> {
    let number = article_number(&value["article_no"])?;
    let verified = epoch(&value["verified_at"])?;
    let items = list_json(&value["evidence"])?;
    let items = items.as_array()?;
    let proof: Vec<_> = items
        .iter()
        .filter_map(|entry| evidence(entry, &number))
        .collect();
    clean.unexplained_evidence += items.len() - proof.len();
    if proof.is_empty() {
        return None;
    }
    Some((
        verified.to_string(),
        json!({
            "platform": value["platform"], "product_id": value["product_id"], "article_no": number,
            "verified_at_ms": verified, "evidence": proof,
        }),
    ))
}
