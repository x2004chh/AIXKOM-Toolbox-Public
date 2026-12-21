use super::*;
#[derive(Debug, PartialEq)]
pub struct RoiLocal {
    pub manual: Option<WorkbenchRoiRow>,
    pub api: Option<RoiRow>,
}
/// Inspection is performed by the caller outside the write transaction.
#[derive(Debug)]
pub struct RoiFresh {
    pub account: String,
    pub old: String,
    pub action_change: bool,
    pub reason: String,
    pub old_seen: f64,
}
#[derive(Debug)]
pub struct RoiClaim {
    ticket: SqlCell,
    account: SqlCell,
    plan: SqlCell,
    stamp: f64,
    manual: f64,
    recorded: f64,
    old_seen: f64,
}
#[derive(Debug)]
pub enum RoiClaimResult {
    Missing,
    Existing(RoiTicketRow),
    Skipped(RoiTicketRow),
    Claimed(RoiClaim),
}
#[derive(Debug)]
pub enum RoiEnd {
    Updated {
        finished: f64,
        target_seen: f64,
        message: String,
    },
    NotSubmitted {
        message: String,
    },
    Unknown {
        message: String,
    },
}
#[derive(Debug, PartialEq)]
pub struct RoiFinishCounts {
    pub manual: usize,
    pub api: usize,
    pub ticket: usize,
}
fn number(value: &SqlCell) -> Result<f64> {
    match value {
        SqlCell::Integer(n) => Ok(*n as f64),
        SqlCell::Real(n) => Ok(*n),
        SqlCell::Text(s) => s
            .trim()
            .parse()
            .map_err(|_| Error::Invalid("invalid numeric storage value")),
        SqlCell::Blob(s) => std::str::from_utf8(s)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or(Error::Invalid("invalid numeric storage value")),
        SqlCell::Null => Err(Error::Invalid("invalid numeric storage value")),
    }
}
impl ReadSnapshot<'_> {
    pub fn api_roi(&self, key: RoiKey<'_>) -> Result<Option<RoiRow>> {
        one(
            self.0,
            "SELECT * FROM qc_roi WHERE account=? AND plan=?",
            params![key.account, key.plan],
        )
    }
    pub fn manual_roi(&self, plan: Option<&str>) -> Result<Option<WorkbenchRoiRow>> {
        one(
            self.0,
            "SELECT * FROM qc_workbench_roi WHERE plan=?",
            params![plan],
        )
    }
    pub fn roi_local(&self, key: RoiKey<'_>) -> Result<RoiLocal> {
        Ok(RoiLocal {
            manual: self.manual_roi(key.plan)?,
            api: self.api_roi(key)?,
        })
    }
    pub fn roi_ticket(&self, ticket: Option<&str>) -> Result<Option<RoiTicketRow>> {
        one(
            self.0,
            "SELECT * FROM qc_workbench_roi_tickets WHERE ticket=?",
            params![ticket],
        )
    }
}
impl BatchWrite<'_> {
    pub fn claim_api_roi(&self, key: RoiKey<'_>, stamp: f64, old: f64) -> Result<usize> {
        Ok(self.0.execute(
            "UPDATE qc_roi SET changed=? WHERE account=? AND plan=? AND changed<=? AND seen=?",
            params![stamp, key.account, key.plan, stamp - 3600.0, old],
        )?)
    }
    pub fn release_api_roi(&self, key: RoiKey<'_>, stamp: f64) -> Result<usize> {
        Ok(self.0.execute(
            "UPDATE qc_roi SET changed=0 WHERE account=? AND plan=? AND changed=?",
            params![key.account, key.plan, stamp],
        )?)
    }
    pub fn finish_api_roi(&self, key: RoiKey<'_>, finished: f64, target: f64) -> Result<usize> {
        Ok(self.0.execute(
            "UPDATE qc_roi SET changed=?,seen=? WHERE account=? AND plan=?",
            params![finished, target, key.account, key.plan],
        )?)
    }
    pub fn claim_workbench_roi(
        &self,
        ticket: &str,
        fresh: &RoiFresh,
        stamp: f64,
    ) -> Result<RoiClaimResult> {
        let Some(mut row) = self.read().roi_ticket(Some(ticket))? else {
            return Ok(RoiClaimResult::Missing);
        };
        if row.state != SqlCell::Text("preview".into()) {
            return Ok(RoiClaimResult::Existing(row));
        }
        let manual: Option<WorkbenchRoiRow> = one(
            self.0,
            "SELECT * FROM qc_workbench_roi WHERE plan=?",
            params![row.plan],
        )?;
        let api: Option<RoiRow> = one(
            self.0,
            "SELECT * FROM qc_roi WHERE account=? AND plan=?",
            params![row.account, row.plan],
        )?;
        let manual = manual
            .as_ref()
            .map(|r| number(&r.changed))
            .transpose()?
            .unwrap_or(0.0);
        let recorded = api
            .as_ref()
            .map(|r| number(&r.changed))
            .transpose()?
            .unwrap_or(0.0);
        let message = if !fresh.action_change {
            fresh.reason.clone()
        } else if row.account != SqlCell::Text(fresh.account.clone())
            || row.before_value != SqlCell::Text(fresh.old.clone())
        {
            "账户或原 ROI 已改变，请重新预览。".into()
        } else if (if recorded > manual { recorded } else { manual }) + 3600.0 > stamp {
            "已有其他提交占用本计划，尚未满一小时。".into()
        } else {
            String::new()
        };
        if !message.is_empty() {
            self.0.execute(
                "UPDATE qc_workbench_roi_tickets SET state='skipped',message=? WHERE ticket=?",
                params![message, ticket],
            )?;
            row.state = SqlCell::Text("skipped".into());
            row.message = SqlCell::Text(message);
            return Ok(RoiClaimResult::Skipped(row));
        }
        self.0.execute(
            "UPDATE qc_workbench_roi_tickets SET state='submitting' WHERE ticket=?",
            params![ticket],
        )?;
        self.0.execute(
            "INSERT OR REPLACE INTO qc_workbench_roi VALUES (?,?)",
            params![row.plan, stamp],
        )?;
        self.0.execute(
            "INSERT OR REPLACE INTO qc_roi VALUES (?,?,?,?)",
            params![row.account, row.plan, stamp, fresh.old_seen],
        )?;
        Ok(RoiClaimResult::Claimed(RoiClaim {
            ticket: row.ticket,
            account: row.account,
            plan: row.plan,
            stamp,
            manual,
            recorded,
            old_seen: fresh.old_seen,
        }))
    }
    pub fn finish_workbench_roi(&self, claim: &RoiClaim, end: &RoiEnd) -> Result<RoiFinishCounts> {
        let (state, message, values) = match end {
            RoiEnd::Updated {
                finished,
                target_seen,
                message,
            } => (
                "updated",
                message,
                Some((*finished, *finished, *target_seen)),
            ),
            RoiEnd::NotSubmitted { message } => (
                "skipped",
                message,
                Some((claim.manual, claim.recorded, claim.old_seen)),
            ),
            RoiEnd::Unknown { message } => ("unknown", message, None),
        };
        let (manual, api) = if let Some((manual, recorded, seen)) = values {
            (
                self.0.execute(
                    "UPDATE qc_workbench_roi SET changed=? WHERE plan=? AND changed=?",
                    params![manual, claim.plan, claim.stamp],
                )?,
                self.0.execute(
                    "UPDATE qc_roi SET changed=?,seen=? WHERE account=? AND plan=? AND changed=?",
                    params![recorded, seen, claim.account, claim.plan, claim.stamp],
                )?,
            )
        } else {
            (0, 0)
        };
        let ticket = self.0.execute(
            "UPDATE qc_workbench_roi_tickets SET state=?,message=? WHERE ticket=?",
            params![state, message, claim.ticket],
        )?;
        Ok(RoiFinishCounts {
            manual,
            api,
            ticket,
        })
    }
}
impl BatchWrite<'_> {
    pub fn insert_roi_ticket(&self, row: &RoiTicketRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT INTO qc_workbench_roi_tickets VALUES (?,?,?,?,?,?,?)"###,
            params![
                &row.ticket,
                &row.account,
                &row.plan,
                &row.before_value,
                &row.target,
                &row.state,
                &row.message
            ],
        )?)
    }
    pub fn replace_manual_roi(&self, row: &WorkbenchRoiRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT OR REPLACE INTO qc_workbench_roi VALUES (?,?)"###,
            params![&row.plan, &row.changed],
        )?)
    }
    pub fn replace_api_roi(&self, row: &RoiRow) -> Result<usize> {
        Ok(self.0.execute(
            r###"INSERT OR REPLACE INTO qc_roi VALUES (?,?,?,?)"###,
            params![&row.account, &row.plan, &row.changed, &row.seen],
        )?)
    }
}
