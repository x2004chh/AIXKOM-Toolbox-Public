#![forbid(unsafe_code)]
use qc_types::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub use qc_types::Clock;
pub fn clean_detail(detail: &Value) -> Value {
    let mut result = json!({});
    for (key, v) in detail.as_object().into_iter().flatten() {
        match key.as_str() {
            "current" | "total" | "loaded" | "selected" | "page"
                if v.as_u64().is_some_and(|n| n <= 10_000_000) =>
            {
                result[key] = v.clone()
            }
            "value" if v.is_boolean() => result[key] = v.clone(),
            "value" if v.is_number() => {
                let raw = if v.is_f64() {
                    format!("{:?}", v.as_f64().unwrap())
                } else {
                    v.to_string()
                };
                let val = if let Some((m, e)) = raw.split_once('e') {
                    format!("{m}e{:+03}", e.parse::<i32>().unwrap())
                } else {
                    raw
                };
                result[key] = json!(val);
            }
            "label" | "value" | "account_id" | "account_name" if v.is_string() => {
                let s: String = v.as_str().unwrap().chars().filter(|c| *c >= ' ').collect();
                result[key] = json!(trim(&s).chars().take(200).collect::<String>());
            }
            _ => {}
        }
    }
    result
}
fn phase_kind(phase: &str) -> &'static str {
    match phase {
        "submitting" | "confirming_conflict" | "checking_receipt" | "pausing_plan" => {
            "waiting_platform"
        }
        "preparing_draft"
        | "opening_product"
        | "searching_product"
        | "selecting_product"
        | "reading_accounts"
        | "selecting_accounts"
        | "adding_account"
        | "confirming_accounts"
        | "verifying_accounts"
        | "setting_option"
        | "filling_field"
        | "filling_settings"
        | "opening_materials"
        | "opening_videos"
        | "reading_videos"
        | "selecting_video"
        | "confirming_videos"
        | "verifying_videos"
        | "closing_materials"
        | "verifying_draft"
        | "checking_product"
        | "checking_pause"
        | "checking_plans" => "waiting_page",
        _ => "idle",
    }
}
pub fn with_wait_progress(batch: &Value, clock: &impl Clock) -> RuleResult {
    let activity = &batch["activity"];
    let phase = activity["phase"].as_str().unwrap_or_default();
    let mut state = phase_kind(phase);
    let received: BTreeSet<_> = batch["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            truthy(&row["plan_id"])
                && matches!(
                    row["status"].as_str(),
                    Some("published" | "published_pause_pending" | "paused")
                )
        })
        .filter_map(|row| row["item_id"].as_str().filter(|s| !s.is_empty()))
        .collect();
    let mut seconds = 0;
    if activity["item_id"]
        .as_str()
        .is_some_and(|s| received.contains(s))
    {
        state = "receipt_obtained"
    } else if state != "idle" {
        let key = if phase == "checking_plans" {
            "started_at"
        } else {
            "updated_at"
        };
        let mut start = activity
            .get(key)
            .ok_or_else(|| format!("KeyError: '{key}'"))?;
        for step in activity["steps"].as_array().into_iter().flatten().rev() {
            if phase_kind(step["phase"].as_str().unwrap_or_default()) != state {
                break;
            }
            start = &step["at"];
        }
        seconds =
            (clock.now() - start.as_f64().ok_or("TypeError: invalid timestamp")?).max(0.) as i64;
    }
    let mut view = batch.clone();
    view["wait_state"] = json!(state);
    view["wait_seconds"] = json!(seconds);
    if truthy(activity) {
        view["activity"]["wait_state"] = json!(state);
        view["activity"]["wait_seconds"] = json!(seconds)
    } else {
        view["activity"] = activity.clone()
    }
    if let Some(rows) = view.get_mut("rows").and_then(Value::as_array_mut) {
        for row in rows {
            if row["item_id"]
                .as_str()
                .is_some_and(|s| received.contains(s))
            {
                row["wait_state"] = json!("receipt_obtained");
                row["wait_seconds"] = json!(0);
            }
        }
    }
    Ok(view)
}

/// The adapter maps either Python callback signature to one Rust delivery operation.
pub trait StepObserver {
    type Error;
    fn observe(&mut self, phase: &str, detail: Value) -> Result<(), Self::Error>;
}

pub fn report_step(observer: &mut impl StepObserver, phase: &str, detail: &Value) {
    if phase != "checking_plans" && phase_kind(phase) != "idle" {
        let _ = observer.observe(phase, clean_detail(detail));
    }
}
