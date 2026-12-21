//! Display-only evidence. No journal value can authorize a later submission.
use super::{
    dedicated_batch_archive as archive,
    dedicated_workbench_batch::{array, err, text, truth},
};
use aixkom_dedicated_session::session::{Error, Result};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use aixkom_store::BatchWrite;
use serde_json::{Value, json};
pub(super) fn begin(
    tx: &BatchWrite<'_>,
    batch: &str,
    owner: &str,
    items: &Value,
    scope: &str,
    conflicts: bool,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    archive::validate(&tx.read(), batch, owner)?;
    let mut value = archive::read(&tx.read(), batch, owner)?;
    let token = value["run_token"].clone();
    if !truth(&token) {
        return Err(err("本批执行标记尚未建立，请重新读取进度。"));
    }
    let record = json!({"run_id":token,"account_id":owner,"item_ids":items,"scope":scope,
        "accept_delivery_conflicts":conflicts,"started_at":clock(),"finished_at":null});
    let old = value["last_run"].clone();
    let mut history = array(&value["run_history"]).to_vec();
    if old.is_object() && old["run_id"] != token {
        history.push(old);
        if history.len() > 5 {
            history.drain(..history.len() - 5);
        }
    }
    value["last_run"] = record;
    value["run_history"] = json!(history);
    archive::write(tx, batch, owner, &value)
}
pub(super) fn attempt(
    tx: &BatchWrite<'_>,
    batch: &str,
    owner: &str,
    item: &str,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    let mut value = archive::read(&tx.read(), batch, owner)?;
    let run = value.get("last_run").cloned().unwrap_or(json!({}));
    if run["run_id"] != value["run_token"] || !array(&run["item_ids"]).contains(&json!(item)) {
        return Ok(());
    }
    if value.get("item_attempts").is_none() {
        value["item_attempts"] = json!({});
    }
    let old = &value["item_attempts"][item];
    let count = if old["run_id"] == run["run_id"] {
        old["attempt_count"].as_i64().unwrap_or(0)
    } else {
        0
    };
    value["item_attempts"][item] = json!({"run_id":run["run_id"],"item_id":item,"scope":run["scope"],
        "accept_delivery_conflicts":run["accept_delivery_conflicts"],"started_at":clock(),"attempt_count":count+1,
        "stage":"preparing","diagnostic":null});
    archive::write(tx, batch, owner, &value)
}
pub(super) struct Outcome<'a> {
    pub status: &'a str,
    pub message: &'a str,
    pub error: Option<&'a Error>,
    pub stage: &'a str,
}
pub(super) fn outcome(
    tx: &BatchWrite<'_>,
    batch: &str,
    owner: &str,
    item: &str,
    result: &Outcome<'_>,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    let Outcome {
        status,
        message,
        error,
        stage,
    } = *result;
    let mut value = archive::read(&tx.read(), batch, owner)?;
    let Some(mut current) = value["item_attempts"]
        .get(item)
        .filter(|v| truth(v))
        .cloned()
    else {
        return Ok(());
    };
    let safe = diagnostic(
        &Evidence {
            message,
            ..Default::default()
        },
        stage,
        &Value::Null,
        WriteState::None,
    )["reason"]
        .clone();
    if current["stage"] == status && current["message"] == safe && error.is_none() {
        return Ok(());
    }
    current["stage"] = json!(status);
    current["updated_at"] = json!(clock());
    if ["published", "paused", "ready"].contains(&status) {
        current["diagnostic"] = Value::Null;
    } else if let Some(error) = error {
        let detail = diagnostic(
            &Evidence {
                message: &error.message,
                reported: &error.code,
                kind: &error.kind,
                ..Default::default()
            },
            stage,
            &Value::Null,
            WriteState::None,
        );
        let mut kept = json!({});
        for key in [
            "stage",
            "reason",
            "recovery",
            "retryable",
            "next_action",
            "write_state",
            "reported_code",
            "evidence_level",
        ] {
            kept[key] = detail[key].clone();
        }
        let code = text(&detail["code"]);
        kept["code"] = json!(if !code.is_empty()
            && code.len() <= 80
            && code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            code
        } else {
            ""
        });
        current["diagnostic"] = kept;
    }
    current["message"] = safe;
    value["item_attempts"][item] = current;
    archive::write(tx, batch, owner, &value)
}
pub(super) fn finish(
    tx: &BatchWrite<'_>,
    batch: &str,
    owner: &str,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    let mut value = archive::read(&tx.read(), batch, owner)?;
    if truth(&value["last_run"]) && value["last_run"]["run_id"] == value["run_token"] {
        value["last_run"]["finished_at"] = json!(clock());
        value["last_run"]["ended_by"] = json!(if truth(&value["archived"]) {
            "merchant_pause"
        } else {
            "returned"
        });
        archive::write(tx, batch, owner, &value)?;
    }
    Ok(())
}
pub(super) fn submission_event(
    tx: &BatchWrite<'_>,
    batch: &str,
    owner: &str,
    item: &str,
    code: &str,
    clock: &dyn Fn() -> f64,
) -> Result<()> {
    if ![
        "primary_dispatched",
        "conflict_detected",
        "conflict_confirmed",
        "conflict_cancelled",
        "confirmation_unverified",
        "receipt_timeout",
        "receipt_navigation",
        "receipt_multiple",
        "receipt_verified",
    ]
    .contains(&code)
    {
        return Ok(());
    }
    let mut value = archive::read(&tx.read(), batch, owner)?;
    let current = &value["item_attempts"][item];
    if !truth(current) || current["run_id"] != value["run_token"] {
        return Ok(());
    }
    let mut events = array(&current["submission_events"]).to_vec();
    if events.last().is_none_or(|v| v["code"] != code) {
        events.push(json!({"code":code,"at":clock()}));
        if events.len() > 12 {
            events.drain(..events.len() - 12);
        }
        value["item_attempts"][item]["submission_events"] = json!(events);
        archive::write(tx, batch, owner, &value)?;
    }
    Ok(())
}
pub(super) fn attach(value: &Value, rows: &mut [Value]) -> Value {
    let run = &value["last_run"];
    let mut runs = array(&value["run_history"]).to_vec();
    if run.is_object() {
        runs.push(run.clone());
    }
    for row in rows {
        let Some(stored) = value["item_attempts"]
            .get(text(&row["item_id"]))
            .filter(|v| v.is_object())
        else {
            continue;
        };
        row["last_attempt"] = stored.clone();
        if let Some(previous) = runs
            .iter()
            .rev()
            .find(|r| r.is_object() && r["run_id"] == stored["run_id"])
            && array(&previous["item_ids"]).contains(&row["item_id"])
        {
            row["attempt_run"] = previous.clone();
        }
        if stored["diagnostic"].is_object() && stored["stage"] == row["status"] {
            row["recorded_diagnostic"] = stored["diagnostic"].clone();
        }
    }
    if run.is_object() {
        run.clone()
    } else {
        Value::Null
    }
}
