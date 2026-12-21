use super::{Context, Handler};
use aixkom_contracts::{BridgeErrorCode, BridgeReply};
use aixkom_dedicated_session::session::{
    Error, Result,
    receipt_view::{ReceiptPage, can_pause},
};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use aixkom_store::{SqlCell, Store};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) const METHODS: &[(&str, Handler)] = &[("qianchuan_workbench_receipt", handle)];
fn err(e: impl std::fmt::Display) -> Error {
    Error::new(e.to_string(), "", "")
}
fn cell(value: &SqlCell) -> Value {
    match value {
        SqlCell::Text(s) => json!(s),
        SqlCell::Integer(n) => json!(n),
        SqlCell::Real(n) => json!(n),
        SqlCell::Null => Value::Null,
        SqlCell::Blob(_) => Value::Null,
    }
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn truth(v: &Value) -> bool {
    qianchuan_domain::truthy(v)
}
fn pystr(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => v.to_string(),
    }
}
fn decode(v: &SqlCell) -> Result<Value> {
    let SqlCell::Text(s) = v else {
        return Err(err("invalid receipt JSON value"));
    };
    serde_json::from_str(s).map_err(|e| {
        err(aixkom_qianchuan_library::error_message(
            &aixkom_store::Error::Json(e),
        ))
    })
}
fn detail(e: &Error, stage: &str, p: &Value, state: WriteState) -> Value {
    diagnostic(
        &Evidence {
            message: &e.message,
            reported: &e.code,
            kind: &e.kind,
            ..Default::default()
        },
        stage,
        p,
        state,
    )
}
fn failure(e: &Error, stage: &str, p: &Value, state: WriteState) -> BridgeReply {
    let d = detail(e, stage, p, state);
    let reason = d["reason"].as_str().unwrap_or(&e.message).to_owned();
    BridgeReply::failure(BridgeErrorCode::InvalidArgs, &reason, Some(d))
}
pub(crate) struct Receipts<'a> {
    pub store: &'a Store,
}
impl Receipts<'_> {
    pub fn status(&self) -> Result<Value> {
        let rows = self
            .store
            .read_snapshot(|r| r.receipt_status())
            .map_err(err)?;
        let mut out = vec![];
        for row in rows {
            let mut entry = json!({"account_id":cell(&row.account_id),"product_id":cell(&row.product_id),"plan_name":cell(&row.plan_name),"plan_id":cell(&row.plan_id),"status":cell(&row.status),"message":cell(&row.message),"author_ids":decode(&row.authors)?});
            if entry["status"] == "pause_requested" || entry["status"] == "review" {
                entry["diagnostic"] = detail(
                    &err(text(&entry["message"])),
                    "pause",
                    &entry,
                    if entry["status"] == "pause_requested" {
                        WriteState::Unknown
                    } else {
                        WriteState::None
                    },
                );
            }
            out.push(entry);
        }
        Ok(json!({"rows":out}))
    }
    fn update(&self, name: &str, plan: &str, stage: &str, message: &str) -> Result<()> {
        self.store
            .batch_transaction(|tx| tx.update_receipt(name, Some(plan), stage, message))
            .map_err(err)?;
        Ok(())
    }
    pub fn reconcile(
        &self,
        view: &mut dyn ReceiptPage,
        confirmed: Option<&Value>,
        only_name: Option<&str>,
    ) -> Result<Value> {
        let rows = self
            .store
            .read_snapshot(|r| r.pending_receipts(view.account()))
            .map_err(err)?;
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|r| only_name.is_none_or(|name| cell(&r.name) == name))
            .filter(|r| {
                confirmed.is_none_or(|c| {
                    cell(&r.stage) == "needs_confirmation"
                        && cell(&r.account) == c["account_id"]
                        && (if truth(&cell(&r.display)) {
                            cell(&r.display)
                        } else {
                            cell(&r.name)
                        }) == c["plan_name"]
                        && cell(&r.plan) == c["plan_id"]
                })
            })
            .collect();
        if confirmed.is_some() && rows.is_empty() {
            return Err(err(
                "该回执与当前账户、计划 ID 或待确认状态不一致。请重新核对。",
            ));
        }
        for row in rows {
            let name = cell(&row.name);
            let name = text(&name);
            let ids: BTreeSet<String> = [&row.plan, &row.official_id, &row.batch_plan]
                .into_iter()
                .map(cell)
                .filter(truth)
                .map(|v| text(&v).into())
                .collect();
            let plan = if ids.len() == 1 {
                json!(ids.first())
            } else {
                Value::Null
            };
            let display = cell(&row.display);
            let rec = json!({"account":cell(&row.account),"product":cell(&row.product),"name":if truth(&display){display.clone()}else{json!(name)},"authors":cell(&row.authors),"created":if truth(&cell(&row.batch)){cell(&row.submitted)}else{cell(&row.created)},"plan":plan,"stage":cell(&row.stage),"message":cell(&row.message),"display":display,"official_id":cell(&row.official_id),"submitted":cell(&row.submitted),"batch":cell(&row.batch),"batch_plan":cell(&row.batch_plan),"proof":cell(&row.proof),"named":truth(&cell(&row.display)),"preflight_zero":if truth(&cell(&row.proof)){decode(&row.proof)?}else{Value::Null}});
            let attempt = (|| -> Result<()> {
                if ids.len() > 1 {
                    return Err(err("本地回执与批次绑定的计划 ID 不一致，请核对正式计划。"));
                }
                let observed = view.locate(&rec)?;
                if !truth(&observed) {
                    return Ok(());
                }
                let plan = text(&observed["id"]);
                if !aixkom_dedicated_session::session::valid_id(plan)
                    || truth(&rec["plan"]) && rec["plan"] != plan
                {
                    return Err(err("新计划 ID 与已记录回执不一致，请手动核对"));
                }
                if self
                    .store
                    .read_snapshot(|r| r.receipt_plan_used(text(&rec["account"]), plan, name))
                    .map_err(err)?
                {
                    return Err(err("此计划 ID 已属于另一条本机回执，请核对本次新计划。"));
                }
                if observed["state"] == "paused" {
                    return self.update(name, plan, "paused", "已回读官方状态：已暂停");
                }
                if rec["stage"] == "pause_requested" {
                    return self.update(
                        name,
                        plan,
                        "pause_requested",
                        "已请求暂停，等待官方状态或确认弹窗。请在千川核对",
                    );
                }
                if observed["state"] != "active" {
                    return self.update(
                        name,
                        plan,
                        "review",
                        "已取得本批计划 ID，当前状态未确认为可暂停",
                    );
                }
                // Public history reconciliation is observational. Batch recovery is added with R17d.
                if confirmed.is_none() {
                    return self.update(
                        name,
                        plan,
                        "needs_confirmation",
                        "请在官方计划核对所选抖音号及素材仍与无视频草稿一致，然后确认暂停。",
                    );
                }
                if !can_pause(&observed) {
                    return self.update(
                        name,
                        plan,
                        "review",
                        "已定位新计划，未能识别唯一暂停控件，可在官方页暂停后重新核对。",
                    );
                }
                let claimed = self
                    .store
                    .batch_transaction(|tx| {
                        tx.claim_receipt_pause(
                            name,
                            plan,
                            text(&rec["stage"]),
                            "已请求暂停，等待官方状态。",
                        )
                    })
                    .map_err(err)?;
                if claimed == 0 {
                    return Ok(());
                }
                // The reservation is durable before any click; a lost result never repeats it.
                view.pause(&rec, plan, true)?;
                let fresh = view.locate(&rec)?;
                if fresh["id"] == plan && fresh["state"] == "paused" {
                    self.update(name, plan, "paused", "已回读官方状态：已暂停")?;
                }
                Ok(())
            })();
            if let Err(e) = attempt {
                let reason = aixkom_contracts::public_reason(&e.message);
                self.store
                    .batch_transaction(|tx| tx.message_unpaused_receipt(name, &reason))
                    .map_err(err)?;
            }
        }
        self.status()
    }
}

// Shared by the form and batch orchestration; never a bridge action.
pub(crate) fn record(store: &Store, p: &Value, v: &Value, now: f64) -> Result<bool> {
    store
        .batch_transaction(|tx| record_in(tx, p, v, now, true))
        .map_err(err)
}
pub(crate) fn record_in(
    tx: &aixkom_store::BatchWrite<'_>,
    p: &Value,
    v: &Value,
    now: f64,
    standalone: bool,
) -> aixkom_store::Result<bool> {
    use aixkom_store::{ReceiptIdentity, ReceiptInsert};
    let array = |v: &Value| v.as_array().cloned().unwrap_or_default();
    if p["pause_when_empty"] != true {
        return Ok(false);
    }
    let raw = if truth(&p["author_ids"]) {
        &p["author_ids"]
    } else {
        &p["account_ids"]
    };
    let mut selected: Vec<_> = array(raw).iter().map(pystr).collect();
    let mut authors: Vec<_> = array(&v["author_ids"]).iter().map(pystr).collect();
    let rows = array(&v["video_results"]);
    let mut actual: Vec<_> = rows
        .iter()
        .map(|r| r.get("account_id").map(pystr).unwrap_or_default())
        .collect();
    if selected.is_empty()
        || selected.iter().collect::<BTreeSet<_>>().len() != selected.len()
        || !v["video_results"].is_array()
        || rows.iter().any(|r| {
            !r.is_object()
                || r["count"].as_u64() != Some(0)
                || (r.get("added").is_some()
                    && r["added"] != 0
                    && r["added"] != false
                    && r["added"].as_f64() != Some(0.0))
                || truth(&r["selected_ids"])
                || truth(&r["video_ids"])
        })
    {
        return Ok(false);
    }
    selected.sort();
    authors.sort();
    actual.sort();
    let account = pystr(&v["account_id"]);
    let product = pystr(&v["product_id"]);
    if actual != authors
        || authors != selected
        || v["staged"] != true
        || v["all_videos_verified"] != true
        || product != pystr(&p["product_id"])
        || !truth(&p["plan_name"])
        || v["plan_name"] != p["plan_name"]
        || !account.bytes().all(|b| b.is_ascii_digit())
        || !(5..=20).contains(&account.len())
        || account.starts_with('0')
    {
        return Ok(false);
    }
    let key = if truth(&p["receipt_key"]) {
        text(&p["receipt_key"])
    } else {
        text(&v["plan_name"])
    };
    let authors = aixkom_qianchuan_library::dumps(&json!(authors));
    if key != text(&v["plan_name"]) {
        if standalone
            && let Some(row) = tx.read().reusable_loose_receipt(
                &account,
                &product,
                text(&v["plan_name"]),
                &authors,
            )?
        {
            tx.touch_receipt(text(&cell(&row.name)), now)?;
            return Ok(true);
        }
        tx.insert_plan_name_if_absent(key, text(&v["plan_name"]))?;
    }
    let t = |s: &str| SqlCell::Text(s.into());
    tx.insert_receipt(&ReceiptInsert {
        account: t(&account),
        product: t(&product),
        name: t(key),
        authors: t(&authors),
        created: SqlCell::Real(now),
        stage: t("waiting"),
        message: t("已记录无视频草稿，等待官方发布后的新计划 ID"),
    })?;
    tx.read().receipt_matches(&ReceiptIdentity {
        account: &account,
        product: &product,
        name: key,
        authors: &authors,
    })
}
fn handle(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let payload = args.get(1).unwrap_or(&Value::Null);
    let mut entered = false;
    let call = (|| -> Result<Value> {
        if !["status", "reconcile", "confirm_pause"].contains(&action) {
            return Err(err("未知的计划回执操作。"));
        }
        // Policy precedes even Store::open (which may migrate/create a database).
        if action == "confirm_pause" {
            ctx.state
                .registry
                .qianchuan_write_policy
                .require()
                .map_err(err)?;
        }
        if action == "confirm_pause"
            && (!payload.is_object()
                || ["account_id", "plan_id", "plan_name"]
                    .iter()
                    .any(|k| !truth(&payload[*k])))
        {
            return Err(err("请先核对要暂停的新计划。"));
        }
        let store = Store::open(&ctx.state.info.data_root.join("qianchuan")).map_err(err)?;
        let receipts = Receipts { store: &store };
        if action == "status" {
            return receipts.status();
        }
        let confirmed = (action == "confirm_pause").then_some(payload);
        let owner = if confirmed.is_some() {
            payload.get("account_id")
        } else {
            payload.get("advertiser_id")
        };
        if !store
            .read_snapshot(|r| r.has_pending_receipt(owner.and_then(Value::as_str)))
            .map_err(err)?
        {
            return receipts.status();
        }
        let _access = super::dedicated_reads::access(ctx)?;
        super::dedicated_session::provider(ctx)().with_receipts(|view| {
            if owner.is_some_and(truth) && owner != Some(&json!(view.account())) {
                return Err(err("回执页的广告账户与本次选择不同，请切回本批投放户。"));
            }
            entered = true;
            receipts.reconcile(view, confirmed, None)
        })
    })();
    match call {
        Ok(v) => BridgeReply::success(v),
        Err(e) => failure(
            &e,
            if action == "confirm_pause" {
                "pause"
            } else {
                "receipt"
            },
            payload,
            if entered && action == "confirm_pause" {
                WriteState::Unknown
            } else {
                WriteState::None
            },
        ),
    }
}
#[cfg(test)]
#[path = "dedicated_receipt_tests.rs"]
mod tests;
