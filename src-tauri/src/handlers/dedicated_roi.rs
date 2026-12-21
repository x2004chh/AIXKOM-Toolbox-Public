use super::{Context, Handler};
use aixkom_contracts::BridgeReply;
use aixkom_dedicated_session::session::{
    Clock, Error, Result,
    roi_reader::{ClaimResult, DedicatedRoi, RoiTickets, Ticket},
    roi_workflow::{RoiPage, WorkbenchRoi},
};
use aixkom_qianchuan_http::errors::{Evidence, WriteState, diagnostic};
use aixkom_store::{
    RoiClaim, RoiClaimResult, RoiEnd, RoiFresh, RoiKey, RoiTicketRow, SqlCell, Store,
};
use serde_json::{Value, json};
use std::sync::Arc;
pub(crate) const METHODS: &[(&str, Handler)] = &[("qianchuan_workbench_roi", handle)];
fn err(e: impl std::fmt::Display) -> Error {
    Error::new(e.to_string(), "", "")
}
fn text(v: &SqlCell) -> Result<String> {
    if let SqlCell::Text(s) = v {
        Ok(s.clone())
    } else {
        Err(err("invalid ticket storage value"))
    }
}
fn number(v: &SqlCell) -> Result<f64> {
    match v {
        SqlCell::Real(n) => Ok(*n),
        SqlCell::Integer(n) => Ok(*n as f64),
        SqlCell::Text(s) => s.trim().parse().map_err(err),
        SqlCell::Blob(b) => std::str::from_utf8(b)
            .map_err(err)?
            .trim()
            .parse()
            .map_err(err),
        SqlCell::Null => Err(err("invalid numeric storage value")),
    }
}
fn ticket(row: RoiTicketRow) -> Result<Ticket> {
    Ok(Ticket {
        token: text(&row.ticket)?,
        account: text(&row.account)?,
        plan: text(&row.plan)?,
        old: text(&row.before_value)?,
        target: text(&row.target)?,
        state: text(&row.state)?,
        message: text(&row.message)?,
    })
}
pub(crate) struct StoreTickets {
    pub store: Store,
    pub clock: Arc<dyn Clock>,
}
// Only claim_workbench_roi can create the inner capability. Never Clone or serialize it.
pub(crate) struct Reservation {
    claim: RoiClaim,
    target: f64,
}
impl RoiTickets for StoreTickets {
    type Claim = Reservation;
    fn local_changes(&self, account: &str, plan: &str) -> Result<(f64, f64)> {
        let local = self
            .store
            .read_snapshot(|db| {
                db.roi_local(RoiKey {
                    account: Some(account),
                    plan: Some(plan),
                })
            })
            .map_err(err)?;
        Ok((
            local
                .manual
                .as_ref()
                .map(|r| number(&r.changed))
                .transpose()?
                .unwrap_or(0.0),
            local
                .api
                .as_ref()
                .map(|r| number(&r.changed))
                .transpose()?
                .unwrap_or(0.0),
        ))
    }
    fn create_preview(&self, account: &str, plan: &str, old: &str, target: &str) -> Result<String> {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let t = |s: &str| SqlCell::Text(s.into());
        self.store
            .batch_transaction(|tx| {
                tx.insert_roi_ticket(&RoiTicketRow {
                    ticket: t(&token),
                    account: t(account),
                    plan: t(plan),
                    before_value: t(old),
                    target: t(target),
                    state: t("preview"),
                    message: t(""),
                })
            })
            .map_err(err)?;
        Ok(token)
    }
    fn ticket(&self, token: &Value) -> Result<Ticket> {
        let row = self
            .store
            .read_snapshot(|db| db.roi_ticket(token.as_str()))
            .map_err(err)?;
        ticket(row.ok_or_else(|| err("请先取得可修改的计划预览。"))?)
    }
    fn claim(&self, token: &str, fresh: &Value) -> Result<ClaimResult<Reservation>> {
        let s = |k: &str| fresh[k].as_str().unwrap_or_default().to_owned();
        let action_change = fresh["action"] == "change";
        let old = s("old");
        let old_seen = if action_change {
            old.parse::<f64>().map_err(err)?
        } else {
            0.0
        };
        let (result, target) = self
            .store
            .batch_transaction(|tx| {
                let target = tx.read().roi_ticket(Some(token))?.and_then(|r| {
                    if let SqlCell::Text(s) = r.target {
                        s.parse::<f64>().ok()
                    } else {
                        None
                    }
                });
                let result = tx.claim_workbench_roi(
                    token,
                    &RoiFresh {
                        account: s("account_id"),
                        old: old.clone(),
                        action_change,
                        reason: s("reason"),
                        old_seen,
                    },
                    self.clock.wall(),
                )?;
                if matches!(result, RoiClaimResult::Claimed(_)) && target.is_none() {
                    return Err(aixkom_store::Error::Invalid("invalid ticket target"));
                }
                Ok((result, target))
            })
            .map_err(err)?;
        // The transaction has committed before the capability leaves this method.
        Ok(match result {
            RoiClaimResult::Missing => return Err(err("请先取得可修改的计划预览。")),
            RoiClaimResult::Existing(r) => ClaimResult::Existing(ticket(r)?),
            RoiClaimResult::Skipped(r) => ClaimResult::Skipped(ticket(r)?),
            RoiClaimResult::Claimed(claim) => ClaimResult::Claimed(Reservation {
                claim,
                target: target.unwrap(),
            }),
        })
    }
    fn finish(&self, reservation: Reservation, state: &str, message: &str) -> Result<()> {
        self.store
            .batch_transaction(|tx| {
                let end = match state {
                    "updated" => RoiEnd::Updated {
                        finished: self.clock.wall(),
                        target_seen: reservation.target,
                        message: message.into(),
                    },
                    "skipped" => RoiEnd::NotSubmitted {
                        message: message.into(),
                    },
                    "unknown" => RoiEnd::Unknown {
                        message: message.into(),
                    },
                    _ => return Err(aixkom_store::Error::Invalid("invalid ROI finish state")),
                };
                tx.finish_workbench_roi(&reservation.claim, &end)?;
                Ok(())
            })
            .map_err(err)
    }
}
pub(crate) fn roi_diagnostic(message: &str, plan: &str, unknown: bool) -> Value {
    diagnostic(
        &Evidence {
            message,
            ..Default::default()
        },
        "roi",
        &json!({"plan_id":plan}),
        if unknown {
            WriteState::Unknown
        } else {
            WriteState::None
        },
    )
}
struct ExpectedPage {
    page: DedicatedRoi,
    expected: Value,
}
impl RoiPage for ExpectedPage {
    fn read(&self, plan: &str) -> Result<Value> {
        self.page.read(plan)
    }
    fn submit(
        &self,
        account: &str,
        plan: &str,
        old: &str,
        target: &str,
    ) -> std::result::Result<(), aixkom_dedicated_session::session::roi_reader::SubmissionError>
    {
        // Session._check compares str(expected); DedicatedROI.submit compares the raw value.
        if qianchuan_domain::truthy(&self.expected) && self.expected != json!(account) {
            return Err(
                aixkom_dedicated_session::session::roi_reader::SubmissionError::NotSubmitted(err(
                    "预览所属投放账户与当前选择不符，请重新核对计划。",
                )),
            );
        }
        self.page.submit(account, plan, old, target)
    }
}
fn handle(ctx: &Context<'_>, args: &[Value]) -> BridgeReply {
    let action = args.first().and_then(Value::as_str).unwrap_or_default();
    let payload = args.get(1).unwrap_or(&Value::Null);
    let call = || -> Result<Value> {
        if !payload.is_object() || !["preview", "apply"].contains(&action) {
            return Err(err("请选择 ROI 预览或确认修改。"));
        }
        let _lock = super::dedicated_reads::access(ctx)?;
        let session = super::dedicated_session::get(ctx);
        let clock = session.roi_clock();
        let tickets = StoreTickets {
            store: Store::open(&ctx.state.info.data_root.join("qianchuan")).map_err(err)?,
            clock: clock.clone(),
        };
        let raw_expected = &payload["expected_account_id"];
        let expected = if !qianchuan_domain::truthy(raw_expected) {
            None
        } else {
            Some(
                raw_expected
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| raw_expected.to_string()),
            )
        };
        let page = ExpectedPage {
            page: DedicatedRoi { session, expected },
            expected: raw_expected.clone(),
        };
        let roi = WorkbenchRoi {
            tickets: &tickets,
            page: &page,
            clock: clock.as_ref(),
            diagnostic: roi_diagnostic,
        };
        if action == "preview" {
            roi.preview(payload)
        } else {
            roi.apply(payload)
        }
    };
    match call() {
        Ok(v) => BridgeReply::success(v),
        Err(e) => super::dedicated_session::failure(ctx, &e, "roi", payload, false),
    }
}
#[cfg(all(test, feature = "test-doubles"))]
#[path = "dedicated_cross_tests.rs"]
mod cross_tests;
#[cfg(test)]
#[path = "dedicated_r15c_tests.rs"]
mod tests;
